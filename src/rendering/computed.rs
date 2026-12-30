//! Computed style for one element: the user-agent defaults for its tag,
//! then its own cascaded declarations, with inherited properties taken
//! from the parent's computed style (not from re-applied declarations, so
//! `font-size: 2em` does not compound down the tree).

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::Color;
use super::animation::{self, Animations, Direction, Easing, Transitions};
use super::background::{Extent, Fit, Layers, Line, Picture, Shadow, Size, Stop};
use crate::css::{Declaration, Unit, Value};
use crate::dom::Node;

/// Where an inline-level box sits in its line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineAlign {
    Baseline,
    Middle,
    Top,
    Bottom,
}

/// A length that may depend on the containing block: `px + pct% of base`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Len {
    Auto,
    Fixed { px: f32, pct: f32 },
    /// Between two others, as `min()`, `max()` and `clamp()` make with percentages: a place in `LIMITS`.
    Limits(u32),
}

/// The lengths of `Len::Limits`: the least, the wanted and the most, each as `px` and `pct`.
static LIMITS: std::sync::RwLock<Vec<[[f32; 2]; 3]>> = std::sync::RwLock::new(Vec::new());
/// More different ones than any page has; an animated one must not fill the memory.
const MAX_LIMITS: usize = 1 << 16;
const NO_LEAST: [f32; 2] = [f32::NEG_INFINITY, 0.0];
const NO_MOST: [f32; 2] = [f32::INFINITY, 0.0];

/// A width asked for by what is inside the box.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContentSize {
    Min,
    Max,
    Fit,
}

impl Len {
    pub const ZERO: Len = Len::Fixed { px: 0.0, pct: 0.0 };

    pub fn px(px: f32) -> Self {
        Len::Fixed { px, pct: 0.0 }
    }

    /// Against `base`; `None` for `auto`.
    pub fn resolve(self, base: f32) -> Option<f32> {
        match self {
            Len::Auto => None,
            Len::Fixed { px, pct } => Some(px + pct * base / 100.0),
            Len::Limits(_) => {
                let [least, wanted, most] = self.limits().map(|[px, pct]| px + pct * base / 100.0);
                Some(wanted.min(most).max(least))
            }
        }
    }

    fn limits(self) -> [[f32; 2]; 3] {
        match self {
            Len::Limits(at) => LIMITS.read().ok().and_then(|all| all.get(at as usize).copied()).unwrap_or([NO_LEAST, [0.0; 2], NO_MOST]),
            Len::Fixed { px, pct } => [NO_LEAST, [px, pct], NO_MOST],
            Len::Auto => [NO_LEAST, [0.0; 2], NO_MOST],
        }
    }

    fn within(limits: [[f32; 2]; 3]) -> Self {
        let wanted = Len::Fixed { px: limits[1][0], pct: limits[1][1] };
        let Ok(mut all) = LIMITS.write() else { return wanted };
        let at = all.iter().position(|known| *known == limits).unwrap_or_else(|| {
            if all.len() < MAX_LIMITS {
                all.push(limits);
            }
            all.len() - 1
        });
        if all[at] == limits { Len::Limits(at as u32) } else { wanted }
    }

    /// The smaller of two lengths, or the larger one.
    fn pick(self, other: Self, smaller: bool) -> Self {
        let choose = |a: f32, b: f32| if smaller { a.min(b) } else { a.max(b) };
        let (one, two) = match (self, other) {
            (Len::Fixed { px: a, pct: 0.0 }, Len::Fixed { px: b, pct: 0.0 }) => return Len::px(choose(a, b)),
            (Len::Auto, other) | (other, Len::Auto) => return other,
            (fixed @ Len::Fixed { pct: 0.0, .. }, other) => (other, fixed),
            both => both,
        };
        let mut limits = one.limits();
        match two {
            Len::Fixed { px, pct: 0.0 } => {
                for side in [0, 2] {
                    if limits[side][1] == 0.0 {
                        limits[side][0] = choose(limits[side][0], px);
                    }
                }
            }
            Len::Fixed { px, pct } if limits[if smaller { 2 } else { 0 }][0].is_infinite() => limits[if smaller { 2 } else { 0 }] = [px, pct],
            _ => return one,
        }
        Self::within(limits)
    }

    /// Like `resolve`, but `auto` is zero.
    pub fn or_zero(self, base: f32) -> f32 {
        self.resolve(base).unwrap_or(0.0)
    }

    pub fn is_auto(self) -> bool {
        matches!(self, Len::Auto)
    }

    /// Whether it needs a definite base to mean anything.
    pub fn has_percent(self) -> bool {
        matches!(self, Len::Fixed { pct, .. } if pct != 0.0) || matches!(self, Len::Limits(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    ListItem,
    Table,
    TableRow,
    TableCell,
    /// thead, tbody, tfoot: rows pass through.
    TableGroup,
    /// The element's box is replaced by its children's.
    Contents,
}

impl Display {
    pub fn is_inline_level(self) -> bool {
        matches!(self, Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid)
    }

    pub fn is_flex(self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex)
    }

    pub fn is_grid(self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid)
    }
}

/// One grid track's sizing function.
#[derive(Clone, Debug, PartialEq)]
pub enum Track {
    Fixed(Len),
    Fr(f32),
    Auto,
    MinContent,
    MaxContent,
    MinMax(Box<Track>, Box<Track>),
    /// `fit-content(...)`: as `auto`, but no larger.
    Fit(Len),
}

/// A track list: fixed tracks, with an optional `repeat(auto-fill | auto-fit, ...)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tracks {
    pub list: Vec<Track>,
    /// The names of the lines, each with the track it is before and whether it comes after the
    /// automatic repetition.
    pub names: Vec<(usize, Rc<str>, bool)>,
    pub auto_repeat: Option<Repeat>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Repeat {
    /// The track of the list it stands before.
    pub at: usize,
    pub tracks: Vec<Track>,
    pub names: Vec<(usize, Rc<str>)>,
    /// `auto-fit`: tracks left empty vanish.
    pub fit: bool,
}

/// One side of an item's place in a grid.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum GridLine {
    #[default]
    Auto,
    /// 1-based, negative from the end; with a name, among the lines called that.
    At(i32, Option<Rc<str>>),
    /// The edge of an area, or the first line called that.
    Named(Rc<str>),
    Span(u32, Option<Rc<str>>),
}

/// Where an item sits on one grid axis.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridPlacement {
    pub start: GridLine,
    pub end: GridLine,
}

/// `grid-auto-flow`, `grid-auto-columns` and `grid-auto-rows`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridAuto {
    pub by_column: bool,
    pub dense: bool,
    pub columns: Vec<Track>,
    pub rows: Vec<Track>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Start,
    Center,
    End,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    /// `normal` and `stretch`: `auto` grid tracks take the free space.
    Normal,
    Start,
    Center,
    End,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Items {
    Stretch,
    Start,
    Center,
    End,
    Baseline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    /// Two digits: `01`.
    DecimalZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    LowerGreek,
    /// The triangles of a closed and an open `<summary>`.
    Closed,
    Open,
}

impl ListStyle {
    fn named(word: &str) -> Option<Self> {
        Some(match word {
            "none" => Self::None,
            "disc" => Self::Disc,
            "circle" => Self::Circle,
            "square" => Self::Square,
            "decimal" => Self::Decimal,
            "decimal-leading-zero" => Self::DecimalZero,
            "lower-alpha" | "lower-latin" => Self::LowerAlpha,
            "upper-alpha" | "upper-latin" => Self::UpperAlpha,
            "lower-roman" => Self::LowerRoman,
            "upper-roman" => Self::UpperRoman,
            "lower-greek" => Self::LowerGreek,
            "disclosure-closed" => Self::Closed,
            "disclosure-open" => Self::Open,
            _ => return None,
        })
    }

    /// The counter `n` in this style, as `counter()` writes it.
    pub fn counter(self, n: i32) -> String {
        let letters = |first: char, count: u32| {
            let mut n = n;
            let mut out = Vec::new();
            while n > 0 {
                n -= 1;
                out.push(char::from_u32(first as u32 + n as u32 % count).unwrap_or(first));
                n /= count as i32;
            }
            out.iter().rev().collect::<String>()
        };
        let roman = || {
            let mut left = n;
            let mut out = String::new();
            for (value, digits) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
                while left >= value {
                    out.push_str(digits);
                    left -= value;
                }
            }
            out
        };
        match self {
            Self::None => String::new(),
            Self::Disc => "•".into(),
            Self::Circle => "◦".into(),
            Self::Square => "▪".into(),
            Self::Closed => "▸".into(),
            Self::Open => "▾".into(),
            Self::DecimalZero => format!("{n:02}"),
            Self::LowerAlpha if n > 0 => letters('a', 26),
            Self::UpperAlpha if n > 0 => letters('A', 26),
            Self::LowerGreek if n > 0 => letters('α', 24),
            Self::LowerRoman if (1..4000).contains(&n) => roman(),
            Self::UpperRoman if (1..4000).contains(&n) => roman().to_uppercase(),
            _ => n.to_string(),
        }
    }

    /// Whether the marker is a number, followed by a full stop.
    pub fn numbers(self) -> bool {
        !matches!(self, Self::None | Self::Disc | Self::Circle | Self::Square | Self::Closed | Self::Open)
    }
}

/// A `clip-path` shape, against the border box.
#[derive(Clone, Debug, PartialEq)]
pub enum ClipShape {
    /// Distances from each side, and corner radii.
    Inset([Len; 4], [Len; 4]),
    /// Radii along x and y (the closest side when unset) and the centre.
    Ellipse([Option<Len>; 2], [Len; 2]),
    Polygon(Vec<[Len; 2]>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineDots {
    Solid,
    Dotted,
    Dashed,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Factor(f32),
    Px(f32),
}

/// The custom properties an element sees: its own over the ones it inherits.
#[derive(Clone, Debug, Default)]
pub struct Vars {
    /// Sorted by name.
    own: Vec<Var>,
    up: Option<Rc<Vars>>,
    depth: u8,
}

#[derive(Clone, Debug)]
enum Var {
    /// As declared.
    Given(Declaration),
    /// Worked out; `None` is invalid here, whatever is inherited.
    Made(Rc<(String, Option<Value>)>),
}

impl Var {
    fn name(&self) -> &str {
        match self {
            Var::Given(declaration) => &declaration.property,
            Var::Made(made) => &made.0,
        }
    }

    fn value(&self) -> Option<&Value> {
        match self {
            Var::Given(declaration) => Some(&declaration.value),
            Var::Made(made) => made.1.as_ref(),
        }
    }
}

impl PartialEq for Var {
    fn eq(&self, other: &Self) -> bool {
        self.name() == other.name() && self.value() == other.value()
    }
}

/// The value last worked out for each declaration, by the address of its name: it is mostly the
/// same for all the elements the declaration is for.
type Made = HashMap<usize, Rc<(String, Option<Value>)>>;

impl Vars {
    fn under(up: &Rc<Vars>) -> Self {
        if up.own.is_empty() && up.up.is_none() {
            return Self::default();
        }
        if up.depth < 12 {
            return Self { own: Vec::new(), up: Some(Rc::clone(up)), depth: up.depth + 1 };
        }
        // Deep trees start over with one table, so a lookup stays short.
        let mut own: Vec<Var> = Vec::new();
        let mut level = Some(up);
        while let Some(vars) = level {
            own.extend(vars.own.iter().cloned());
            level = vars.up.as_ref();
        }
        // The sort keeps the nearest of a name first.
        own.sort_by(|a, b| a.name().cmp(b.name()));
        own.dedup_by(|far, near| far.name() == near.name());
        own.retain(|var| var.value().is_some());
        own.shrink_to_fit();
        Self { own, up: None, depth: 0 }
    }

    fn find(&self, name: &str) -> Result<usize, usize> {
        self.own.binary_search_by(|var| var.name().cmp(name))
    }

    pub fn get(&self, name: &str) -> Option<&Value> {
        let mut vars = self;
        loop {
            if let Ok(at) = vars.find(name) {
                return vars.own[at].value();
            }
            vars = vars.up.as_deref()?;
        }
    }

    fn put(&mut self, var: Var) {
        match self.find(var.name()) {
            Ok(at) => self.own[at] = var,
            Err(at) => self.own.insert(at, var),
        }
    }

    fn set(&mut self, declaration: &Declaration, value: Option<Value>, made: &mut Made) {
        let key = declaration.property.as_ptr() as usize;
        let same = made.get(&key).filter(|made| made.0 == declaration.property && made.1 == value);
        let var = same.map_or_else(|| Rc::new((declaration.property.clone(), value)), Rc::clone);
        made.insert(key, Rc::clone(&var));
        self.put(Var::Made(var));
    }

    /// The custom properties of an element that declares `custom` and inherits `up`.
    fn declared(custom: &[&Declaration], up: &Rc<Vars>, made: &mut Made) -> Rc<Vars> {
        let mut vars = Vars::under(up);
        for declaration in custom {
            // `initial` is the guaranteed-invalid value: references to the property use their fallback.
            if matches!(&declaration.value, Value::Keyword(k) if k.eq_ignore_ascii_case("initial")) {
                vars.set(declaration, None, made);
            } else {
                vars.put(Var::Given((*declaration).clone()));
            }
        }
        // A property that refers to itself, directly or through others, is invalid.
        let looped: Vec<&Declaration> = custom.iter().copied().filter(|d| refers_to(vars.get(&d.property), &d.property, &vars, &mut HashSet::new())).collect();
        for declaration in looped {
            vars.set(declaration, None, made);
        }
        // References are resolved here, with this element's values, and inherited resolved.
        let resolved: Vec<(&Declaration, Value)> = custom
            .iter()
            .filter_map(|d| vars.get(&d.property).filter(|v| has_reference(v)).map(|v| (*d, substitute(v, &vars, 0))))
            .collect();
        for (declaration, value) in resolved {
            vars.set(declaration, Some(value).filter(|value| !matches!(value, Value::None)), made);
        }
        vars.own.shrink_to_fit();
        Rc::new(vars)
    }
}

/// The variable tables made in one layout: elements with the same declarations that inherit the
/// same table share theirs. By the address of both, each kept alive while it is a key.
#[derive(Default)]
pub struct SharedVars {
    made: std::cell::RefCell<HashMap<(usize, usize), (Rc<Vars>, Rc<Vars>)>>,
    values: std::cell::RefCell<Made>,
}

impl SharedVars {
    /// `own` must live as long as this does.
    fn of(&self, own: &[Declaration], custom: &[&Declaration], up: &Rc<Vars>) -> Rc<Vars> {
        let key = (own.as_ptr() as usize, Rc::as_ptr(up) as usize);
        if let Some((_, vars)) = self.made.borrow().get(&key) {
            return Rc::clone(vars);
        }
        let vars = Vars::declared(custom, up, &mut self.values.borrow_mut());
        self.made.borrow_mut().insert(key, (Rc::clone(up), Rc::clone(&vars)));
        vars
    }
}

impl PartialEq for Vars {
    fn eq(&self, other: &Self) -> bool {
        let same_up = match (&self.up, &other.up) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        same_up && self.own == other.own
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    /// Names this style: two styles with the same stamp are the same (0: made by layout itself).
    pub stamp: u64,
    pub display: Display,
    pub position: Position,
    pub inset: [Len; 4],
    pub float: bool,
    pub float_right: bool,
    /// `clear`: bit 1 left, bit 2 right.
    pub clear: u8,
    pub visible: bool,
    /// `pointer-events: none`: the box takes no clicks (inherited).
    pub no_pointer: bool,
    pub opacity: f32,
    /// The translation part of `transform` / `translate`; percentages are
    /// of the box's own border box.
    pub translate: [Len; 2],
    pub width: Len,
    pub height: Len,
    /// `width`, `min-width` and `max-width` given as a content size; their `Len` is `auto`.
    pub content_widths: [Option<ContentSize>; 3],
    /// `height` is one of the content keywords, so insets do not stretch the box.
    pub content_height: bool,
    pub min_width: Len,
    pub max_width: Len,
    pub min_height: Len,
    pub max_height: Len,
    pub border_box: bool,
    /// top, right, bottom, left.
    pub margin: [Len; 4],
    pub padding: [Len; 4],
    pub border: [f32; 4],
    pub border_color: [Color; 4],
    /// Corner radii: top left, top right, bottom right, bottom left.
    pub radii: [Len; 4],
    /// Background pictures (images and gradients), if any.
    pub layers: Option<Rc<Layers>>,
    /// `background-clip: text`: the picture only shows through the text.
    pub clip_text: bool,
    pub shadows: Vec<Shadow>,
    /// `object-fit` and `object-position`.
    pub fit: Fit,
    pub fit_position: [Len; 2],
    /// `aspect-ratio`, as width / height.
    pub aspect_ratio: Option<f32>,
    /// How far the text sits above its line's baseline (`vertical-align`), in pixels.
    pub rise: f32,
    pub background: Option<Color>,
    pub background_image: Option<String>,
    /// `mask-image: url(...)`: the box shows the image's shape in its background colour.
    pub mask_image: Option<String>,
    /// `mask-size` and `mask-position`.
    pub mask_size: Size,
    pub mask_position: [Len; 2],
    /// `vertical-align` of an inline-level box, with its rise above the baseline.
    pub line_align: LineAlign,
    pub box_rise: f32,
    pub overflow_hidden: bool,
    /// `overflow: auto` or `scroll` (on either axis): the box scrolls its content with the wheel.
    pub overflow_scroll: bool,
    pub clip_shape: Option<Rc<ClipShape>>,
    /// The properties that make the box hold its absolute and fixed descendants, a bit each.
    pub holds: u8,
    /// `column-count` and `column-width` of a multi-column block.
    pub columns: Option<usize>,
    pub column_width: Len,
    /// `table-layout: fixed`.
    pub table_fixed: bool,
    /// `text-overflow: ellipsis`.
    pub ellipsis: bool,
    /// `line-clamp`: the most lines shown.
    pub line_clamp: Option<usize>,
    /// `appearance: none`: a form control keeps no default look and paints none of its parts.
    pub appearance_none: bool,
    /// `z-index` (None for `auto`): the stacking order of positioned boxes.
    pub z_index: Option<i32>,
    /// The functions of `transform` that are not plain translations (and the translations, in order).
    /// When any is present the box is drawn under a transform matrix (see `flow::translate`).
    pub transform_ops: Vec<TransformOp>,
    /// `transform-origin`: the point a transform turns about, as x and y (default 50% 50%).
    pub transform_origin: [Len; 2],
    // Inherited.
    pub color: Color,
    pub families: std::sync::Arc<[String]>,
    pub font_size: f32,
    /// The metrics of the font, once the layout has asked for them.
    pub font_line: super::FontLine,
    pub weight: u16,
    pub italic: bool,
    pub line_height: LineHeight,
    pub align: Align,
    pub pre: bool,
    /// Line breaks in the text are kept (`pre`, `pre-wrap`, `pre-line`).
    pub line_breaks: bool,
    /// The box is an item of a flex or grid container.
    pub is_item: bool,
    pub nowrap: bool,
    /// `word-break`: where Han, kana and Hangul may break (inherited).
    pub word_break: super::linebreak::WordBreak,
    /// `overflow-wrap: anywhere | break-word`: a line may break between any two characters (inherited).
    pub overflow_wrap: super::linebreak::OverflowWrap,
    pub underline: bool,
    pub strike: bool,
    pub list_style: ListStyle,
    /// `list-style-type: "text"`.
    pub list_text: Option<Rc<str>>,
    pub list_inside: bool,
    /// An open `<details>`, for its summary's triangle.
    pub details_open: bool,
    pub text_indent: Len,
    /// `letter-spacing`, in pixels.
    pub tracking: f32,
    /// The `text-decoration` line's colour (the text's own when unset) and whether it is dotted
    /// or dashed.
    pub line_color: Option<Color>,
    pub line_dots: LineDots,
    pub uppercase: Option<bool>,
    pub vars: Rc<Vars>,
    pub animations: Option<Rc<Animations>>,
    pub transitions: Option<Rc<Transitions>>,
    /// How SVG shapes are painted: what is declared here, and above.
    pub paints: Option<Rc<Vec<Paint>>>,
    pub paints_above: Option<Rc<PaintsAbove>>,
    // Flex.
    pub column: bool,
    pub reverse: bool,
    pub wrap: bool,
    pub justify: Justify,
    pub align_content: Justify,
    /// `None` is `normal`: all but images fill their cell.
    pub justify_items: Option<Items>,
    pub justify_self: Option<Items>,
    pub align_items: Items,
    pub align_self: Option<Items>,
    pub row_gap: f32,
    pub column_gap: f32,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Len,
    pub order: i32,
    // Grid.
    pub grid_columns: Rc<Tracks>,
    pub grid_rows: Rc<Tracks>,
    pub grid_column: GridPlacement,
    pub grid_row: GridPlacement,
    /// `grid-template-areas`: one list of cell names per row (`.` is empty).
    pub grid_areas: Rc<Vec<Vec<String>>>,
    pub grid_auto: Rc<GridAuto>,
    pub vertical_middle: bool,
    /// `<center>` and `align="center"`: block children are centred too.
    pub center_blocks: bool,
    /// Table `cellspacing` and cells' `cellpadding`, from attributes.
    pub cell_spacing: Option<f32>,
    pub cell_padding: Option<f32>,
    /// `border-collapse: collapse` (inherited).
    pub collapse: bool,
    /// `display: table-caption`, which is a block outside a table.
    pub caption: bool,
    /// `caption-side: bottom` (inherited).
    pub caption_below: bool,
}

/// A property SVG shapes are painted by, with its value as an attribute has it.
pub type Paint = (&'static str, String);

/// The paints declared by an element's ancestors, nearest first.
#[derive(Debug, PartialEq)]
pub struct PaintsAbove {
    pub own: Rc<Vec<Paint>>,
    pub up: Option<Rc<PaintsAbove>>,
}

/// The paint properties. The ones after `text-anchor` are not inherited.
const PAINTS: [&str; 18] = [
    "fill", "fill-opacity", "fill-rule", "stroke", "stroke-width", "stroke-opacity", "stroke-linecap", "stroke-linejoin", "stroke-miterlimit", "stroke-dasharray",
    "stroke-dashoffset", "dominant-baseline", "text-anchor", "alignment-baseline", "baseline-shift", "stop-color", "stop-opacity", "transform-origin",
];

pub(super) fn is_paint(name: &str) -> bool {
    PAINTS.contains(&name)
}

fn is_inherited_paint(name: &str) -> bool {
    PAINTS[..13].contains(&name)
}

impl Style {
    /// Declares a paint of this element.
    fn set_paint(&mut self, name: &str, value: String) {
        let Some(name) = PAINTS.iter().find(|known| **known == name) else { return };
        let paints = Rc::make_mut(self.paints.get_or_insert_default());
        paints.retain(|(known, _)| known != name);
        paints.push((name, value));
    }

    /// What this element itself declares for a paint.
    pub fn own_paint(&self, name: &str) -> Option<&str> {
        self.paints.as_ref()?.iter().find(|(known, _)| *known == name).map(|(_, value)| value.as_str())
    }

    /// The value a paint has here, inherited or not.
    pub fn paint(&self, name: &str) -> Option<&str> {
        self.own_paint(name).or_else(|| self.paint_above(name))
    }

    fn paint_above(&self, name: &str) -> Option<&str> {
        let mut above = self.paints_above.as_deref().filter(|_| is_inherited_paint(name));
        while let Some(paints) = above {
            if let Some((_, value)) = paints.own.iter().find(|(known, _)| *known == name) {
                return Some(value);
            }
            above = paints.up.as_deref();
        }
        None
    }

    /// The inherited paints that have a value here.
    pub fn all_paints(&self) -> impl Iterator<Item = (&'static str, &str)> {
        PAINTS[..13].iter().filter_map(|name| Some((*name, self.paint(name)?)))
    }
}

/// What lengths are measured against while computing.
#[derive(Clone, Copy, Debug)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

const ROOT_FONT: f32 = 16.0;

thread_local! {
    /// The root element's font size in the layout this thread runs: what `rem` counts.
    static REM: std::cell::Cell<f32> = const { std::cell::Cell::new(ROOT_FONT) };
}

thread_local! {
    /// Whether the page this thread lays out is in quirks mode.
    static QUIRKS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `work` for a page that is in quirks mode or not.
pub(super) fn with_quirks<T>(quirks: bool, work: impl FnOnce() -> T) -> T {
    let before = QUIRKS.with(|q| q.replace(quirks));
    let out = work();
    QUIRKS.with(|q| q.set(before));
    out
}

pub(super) fn quirks() -> bool {
    QUIRKS.with(std::cell::Cell::get)
}

/// Sets what `rem` counts: the root element's font size, or its initial value for `None`.
pub(super) fn set_rem(size: Option<f32>) {
    REM.with(|rem| rem.set(size.unwrap_or(ROOT_FONT)));
}

impl Style {
    /// The style of the root's parent: initial values.
    pub fn initial() -> Self {
        Style {
            stamp: 0,
            display: Display::Inline,
            position: Position::Static,
            inset: [Len::Auto; 4],
            float: false,
            float_right: false,
            clear: 0,
            visible: true,
            no_pointer: false,
            opacity: 1.0,
            translate: [Len::ZERO; 2],
            width: Len::Auto,
            height: Len::Auto,
            content_widths: [None; 3],
            content_height: false,
            min_width: Len::Auto,
            max_width: Len::Auto,
            min_height: Len::Auto,
            max_height: Len::Auto,
            border_box: false,
            margin: [Len::ZERO; 4],
            padding: [Len::ZERO; 4],
            border: [0.0; 4],
            border_color: [Color::new(0, 0, 0, 255); 4],
            radii: [Len::ZERO; 4],
            layers: None,
            clip_text: false,
            shadows: Vec::new(),
            fit: Fit::Fill,
            fit_position: [Len::Fixed { px: 0.0, pct: 50.0 }; 2],
            aspect_ratio: None,
            rise: 0.0,
            background: None,
            background_image: None,
            mask_image: None,
            mask_size: Size::AUTO,
            mask_position: [Len::ZERO; 2],
            line_align: LineAlign::Baseline,
            box_rise: 0.0,
            overflow_hidden: false,
            overflow_scroll: false,
            appearance_none: false,
            z_index: None,
            transform_ops: Vec::new(),
            transform_origin: [Len::Fixed { px: 0.0, pct: 50.0 }; 2],
            color: Color::new(0, 0, 0, 255),
            families: ["serif".into()].into(),
            font_size: ROOT_FONT,
            font_line: super::FontLine::estimated(ROOT_FONT),
            weight: 400,
            italic: false,
            line_height: LineHeight::Normal,
            align: Align::Start,
            pre: false,
            line_breaks: false,
            is_item: false,
            nowrap: false,
            word_break: super::linebreak::WordBreak::Normal,
            overflow_wrap: super::linebreak::OverflowWrap::Normal,
            underline: false,
            strike: false,
            list_style: ListStyle::Disc,
            list_text: None,
            list_inside: false,
            details_open: false,
            text_indent: Len::ZERO,
            tracking: 0.0,
            line_color: None,
            line_dots: LineDots::Solid,
            clip_shape: None,
            holds: 0,
            columns: None,
            column_width: Len::Auto,
            table_fixed: false,
            collapse: false,
            caption: false,
            caption_below: false,
            ellipsis: false,
            line_clamp: None,
            uppercase: None,
            vars: Rc::default(),
            animations: None,
            transitions: None,
            paints: None,
            paints_above: None,
            column: false,
            reverse: false,
            wrap: false,
            justify: Justify::Normal,
            align_content: Justify::Normal,
            justify_items: None,
            justify_self: None,
            align_items: Items::Stretch,
            align_self: None,
            row_gap: 0.0,
            column_gap: 0.0,
            grow: 0.0,
            shrink: 1.0,
            basis: Len::Auto,
            order: 0,
            grid_columns: Rc::new(Tracks::default()),
            grid_rows: Rc::new(Tracks::default()),
            grid_column: GridPlacement::default(),
            grid_row: GridPlacement::default(),
            grid_areas: Rc::new(Vec::new()),
            grid_auto: Rc::new(GridAuto::default()),
            vertical_middle: false,
            center_blocks: false,
            cell_spacing: None,
            cell_padding: None,
        }
    }

    /// A child's starting point: inherited properties from `self`, the rest
    /// initial.
    pub fn inherit(&self) -> Self {
        Style {
            color: self.color,
            families: self.families.clone(),
            font_size: self.font_size,
            font_line: self.font_line,
            weight: self.weight,
            italic: self.italic,
            line_height: self.line_height,
            align: self.align,
            center_blocks: self.center_blocks,
            pre: self.pre,
            line_breaks: self.line_breaks,
            nowrap: self.nowrap,
            word_break: self.word_break,
            overflow_wrap: self.overflow_wrap,
            underline: self.underline,
            strike: self.strike,
            list_style: self.list_style,
            list_text: self.list_text.clone(),
            list_inside: self.list_inside,
            text_indent: self.text_indent,
            collapse: self.collapse,
            caption_below: self.caption_below,
            tracking: self.tracking,
            line_color: self.line_color,
            line_dots: self.line_dots,
            uppercase: self.uppercase,
            visible: self.visible,
            rise: self.rise,
            no_pointer: self.no_pointer,
            vars: Rc::clone(&self.vars),
            paints_above: match &self.paints {
                Some(own) => Some(Rc::new(PaintsAbove { own: Rc::clone(own), up: self.paints_above.clone() })),
                None => self.paints_above.clone(),
            },
            ..Style::initial()
        }
    }

    /// Used line height in pixels.
    pub fn line_px(&self) -> f32 {
        match self.line_height {
            LineHeight::Normal => self.font_line.height,
            LineHeight::Factor(f) => self.font_size * f,
            LineHeight::Px(px) => px,
        }
    }

    pub fn text_style(&self) -> super::TextStyle {
        super::TextStyle {
            families: crate::fonts::resolve(&self.families, self.weight, self.italic),
            size: self.font_size,
            weight: self.weight,
            line_height: self.line_px(),
            italic: self.italic,
            tracking: self.tracking,
        }
    }

    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }
}

fn tag_of(node: &Node) -> Option<String> {
    match node.node_type() {
        crate::dom::NodeType::Element { tag_name, .. } => Some(tag_name.to_ascii_lowercase()),
        _ => None,
    }
}

/// Whether an element's text is underlined when nothing says otherwise.
fn draws_line(tag: &str, node: &Node) -> bool {
    match tag {
        "u" | "ins" => true,
        "a" => node.get_attribute("href").is_some(),
        "abbr" | "acronym" => node.get_attribute("title").is_some(),
        _ => false,
    }
}

/// Computes `node`'s style. `own` is its cascaded declarations.
pub fn compute(node: &Node, own: &[Declaration], parent: &Style, viewport: Viewport) -> Style {
    compute_sharing(node, own, parent, viewport, None)
}

/// `compute`, taking variable tables from `shared` when it has them; `own` must outlive it.
pub fn compute_sharing(node: &Node, own: &[Declaration], parent: &Style, viewport: Viewport, shared: Option<&SharedVars>) -> Style {
    let mut style = parent.inherit();
    let Some(tag) = tag_of(node) else {
        return style;
    };
    user_agent(&tag, node, &mut style, parent);
    presentational_hints(&tag, node, &mut style, parent, viewport);
    // `appearance: none` drops the control's default box; author declarations below still apply.
    let appearance_none = own.iter().any(|d| {
        matches!(d.property.as_str(), "appearance" | "-webkit-appearance") && matches!(&d.value, crate::css::values::Value::Keyword(k) if k.eq_ignore_ascii_case("none"))
    });
    if appearance_none && matches!(tag.as_str(), "input" | "button" | "select" | "textarea") {
        style.background = None;
        style.border = [0.0; 4];
        style.radii = [Len::ZERO; 4];
    }
    style.appearance_none = appearance_none;
    // Custom properties first: they may be used by any other declaration.
    let custom: Vec<&Declaration> = own.iter().filter(|d| d.property.starts_with("--")).collect();
    if !custom.is_empty() {
        style.vars = shared.map_or_else(|| Vars::declared(&custom, &style.vars, &mut Made::new()), |shared| shared.of(own, &custom, &style.vars));
    }
    // What the browser's own rules give, for `revert`.
    let plain = own.iter().any(|d| reset(&d.value) == Some(Reset::Revert)).then(|| style.clone());
    let source = |reset: Reset, property: &str| match reset {
        Reset::Unset if is_inherited(property) => Cow::Borrowed(parent),
        Reset::Revert => plain.as_ref().map_or_else(|| Cow::Owned(Style::initial()), Cow::Borrowed),
        _ => Cow::Owned(Style::initial()),
    };
    // `all` undoes what is declared before it.
    let mut own = own;
    if let Some(at) = own.iter().rposition(|d| d.property.eq_ignore_ascii_case("all")) {
        let vars = Rc::clone(&style.vars);
        match reset(&own[at].value) {
            Some(Reset::Initial) => style = Style { font_line: style.font_line, ..Style::initial() },
            Some(Reset::Unset) => style = parent.inherit(),
            Some(Reset::Revert) => style = plain.clone().unwrap_or(style),
            None => {}
        }
        style.vars = vars;
        own = &own[at + 1..];
    }
    // `em` means the element's own font size, wherever it is declared.
    let is_font = |p: &str| p.eq_ignore_ascii_case("font") || p.eq_ignore_ascii_case("font-size");
    for first in [true, false] {
        for declaration in own {
            if declaration.property.starts_with("--") || is_font(&declaration.property) != first {
                continue;
            }
            let property = if declaration.property.bytes().any(|b| b.is_ascii_uppercase()) { Cow::Owned(declaration.property.to_ascii_lowercase()) } else { Cow::Borrowed(declaration.property.as_str()) };
            // A plain value has nothing to replace.
            let value = match &declaration.value {
                plain @ (Value::Keyword(_) | Value::Length(..) | Value::Color(_) | Value::String(_) | Value::None) => Cow::Borrowed(plain),
                value => Cow::Owned(substitute(value, &style.vars, 0)),
            };
            if let Some(reset) = reset(&value) {
                if property.starts_with("border") && property.ends_with("color") {
                    apply(&property, &Value::Keyword("currentcolor".into()), &mut style, parent, viewport);
                    continue;
                }
                if take_one(&property, &mut style, &source(reset, &property)) {
                    if let Some((bit, _)) = holds(&property, &value) {
                        style.holds &= !bit;
                    }
                    continue;
                }
            }
            apply(&property, &value, &mut style, parent, viewport);
        }
    }
    if node.get_attribute("hidden").is_some() && !own.iter().any(|d| d.property.eq_ignore_ascii_case("display")) {
        style.display = Display::None;
    }
    // An inline box is not transformed.
    let in_items = parent.display.is_flex() || parent.display.is_grid() || (parent.display == Display::Contents && parent.is_item);
    if style.display == Display::Inline && !in_items && !style.float && !style.is_out_of_flow() {
        style.holds = 0;
    }
    if style.animations.as_ref().is_some_and(|lists| lists.names.iter().all(|name| name.eq_ignore_ascii_case("none"))) {
        style.animations = None;
    }
    // A clamped box shows its first lines, whatever flexible box it was declared as.
    if style.line_clamp.is_some() && style.column {
        style.display = match style.display {
            Display::Flex => Display::Block,
            Display::InlineFlex => Display::InlineBlock,
            other => other,
        };
    }
    style.is_item = in_items;
    // The lines of the text around it do not enter a box that is no part of that text.
    let apart = style.float || style.is_out_of_flow() || matches!(style.display, Display::InlineBlock | Display::InlineFlex | Display::InlineGrid);
    if apart && (parent.underline || parent.strike) && !own.iter().any(|d| d.property.starts_with("text-decoration")) {
        style.underline &= !parent.underline || draws_line(&tag, node);
        style.strike &= !parent.strike || matches!(tag.as_str(), "s" | "del" | "strike");
    }
    if style.display != Display::Inline {
        style.box_rise = style.rise;
        style.rise = 0.0;
    }
    if style.clip_text {
        // Text cannot be filled with a picture: it takes the gradient's first colour.
        let first = style.layers.take().and_then(|layers| layers.pictures.iter().find_map(|picture| match picture {
            Picture::Linear { stops, .. } | Picture::Radial { stops, .. } | Picture::Conic { stops, .. } => stops.first().map(|stop| stop.color),
            _ => None,
        }));
        if let Some(color) = first.or(style.background).filter(|_| style.color.a == 0) {
            style.color = color;
        }
        style.background = None;
        style.background_image = None;
    }
    style
}

fn clip_shape(value: &Value, font: f32, viewport: Viewport) -> Option<ClipShape> {
    let Value::Function(name, args) = parts(value).into_iter().find(|v| matches!(v, Value::Function(..)))? else { return None };
    let args: Vec<&Value> = args.iter().flat_map(parts).collect();
    let lengths = |values: &[&Value]| -> Vec<Len> { values.iter().filter_map(|v| length(v, font, viewport)).filter(|l| !l.is_auto()).collect() };
    let split = |word: &str| args.iter().position(|v| keyword(v).as_deref() == Some(word)).unwrap_or(args.len());
    let sides = |given: &[Len]| -> [Len; 4] {
        let at = |i: usize| given.get(i).copied();
        let top = at(0).unwrap_or(Len::ZERO);
        let right = at(1).unwrap_or(top);
        [top, right, at(2).unwrap_or(top), at(3).unwrap_or(right)]
    };
    match name.to_ascii_lowercase().as_str() {
        "polygon" => {
            let points: Vec<[Len; 2]> = lengths(&args).chunks_exact(2).map(|p| [p[0], p[1]]).collect();
            (points.len() >= 3).then_some(ClipShape::Polygon(points))
        }
        "inset" => {
            let round = split("round");
            Some(ClipShape::Inset(sides(&lengths(&args[..round])), sides(&lengths(args.get(round + 1..).unwrap_or(&[])))))
        }
        "circle" | "ellipse" => {
            let at = split("at");
            let radii = lengths(&args[..at]);
            let first = radii.first().copied();
            let centre = position(args.get(at + 1..).unwrap_or(&[]), font, viewport).unwrap_or([Len::Fixed { px: 0.0, pct: 50.0 }; 2]);
            Some(ClipShape::Ellipse([first, radii.get(1).copied().or(first)], centre))
        }
        _ => None,
    }
}

/// A colour as an attribute has it.
fn colour_text(color: Color) -> String {
    match color.a {
        255 => format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b),
        0 => "none".into(),
        a => format!("#{:02x}{:02x}{:02x}{a:02x}", color.r, color.g, color.b),
    }
}

/// A paint's value as an attribute has it.
fn paint_text(property: &str, value: &Value, font: f32, viewport: Viewport) -> Option<String> {
    let pixels = |value: &Value| match length(value, font, viewport) {
        Some(Len::Fixed { px, pct: 0.0 }) => Some(px),
        _ => number(value),
    };
    match property {
        "fill" | "stroke" | "stop-color" => {
            let first = *parts(value).first()?;
            match first {
                Value::Function(name, args) if name.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Value::String(url) | Value::Keyword(url)) => Some(format!("url({url})")),
                    _ => None,
                },
                Value::Keyword(word) if word.eq_ignore_ascii_case("none") => Some("none".into()),
                Value::Keyword(word) if word.eq_ignore_ascii_case("currentcolor") => Some("currentColor".into()),
                _ => color(first, Color::new(0, 0, 0, 255)).map(colour_text),
            }
        }
        "fill-opacity" | "stroke-opacity" | "stop-opacity" => number(value).map(|n| n.clamp(0.0, 1.0).to_string()),
        "stroke-width" | "stroke-dashoffset" | "stroke-miterlimit" => pixels(value).map(|n| n.to_string()),
        "stroke-dasharray" => {
            if keyword(value).as_deref() == Some("none") {
                return Some("none".into());
            }
            let lengths: Vec<String> = parts(value).into_iter().filter_map(pixels).map(|n| n.to_string()).collect();
            (!lengths.is_empty()).then(|| lengths.join(" "))
        }
        "transform-origin" => Some(String::new()),
        _ => keyword(value),
    }
}

/// The value an SVG attribute gives a property.
fn attribute_value(name: &str, text: &str) -> Option<Value> {
    if text.contains(['{', '}', ';']) {
        return None;
    }
    let unit = if matches!(name, "font-size" | "letter-spacing") && text.parse::<f32>().is_ok() { "px" } else { "" };
    let sheet = crate::css::parser::CssParser::new(format!("a{{{name}:{text}{unit}}}")).parse();
    sheet.style_rules().into_iter().find_map(|rule| match rule {
        crate::css::rules::Rule::StyleRule { declarations, .. } => declarations.first().map(|d| d.value.clone()),
        _ => None,
    })
}

/// The attributes of SVG elements that count as style.
fn svg_hints(node: &Node, style: &mut Style, parent: &Style, viewport: Viewport) {
    let crate::dom::NodeType::Element { attributes, .. } = node.node_type() else { return };
    // The font size first: `em` counts by it.
    let (sizes, rest): (Vec<_>, Vec<_>) = attributes.iter().partition(|a| a.name == "font-size");
    for attribute in sizes.into_iter().chain(rest) {
        let (name, text) = (attribute.name.as_str(), attribute.value.trim());
        if is_paint(name) {
            let quick = match name {
                "fill" | "stroke" | "stop-color" if text == "none" || text == "currentColor" => Some(text.to_string()),
                "fill" | "stroke" | "stop-color" if text.starts_with('#') => css_hex(text),
                "fill-rule" | "stroke-linecap" | "stroke-linejoin" | "text-anchor" | "dominant-baseline" => Some(text.to_ascii_lowercase()).filter(|text| text != "inherit"),
                "stroke-width" | "stroke-miterlimit" => text.parse::<f32>().ok().map(|n| n.to_string()),
                _ => None,
            };
            if let Some(text) = quick.or_else(|| paint_text(name, &attribute_value(name, text)?, style.font_size, viewport)) {
                style.set_paint(name, text);
            }
        } else if matches!(name, "font-size" | "font-family" | "font-weight" | "font-style" | "letter-spacing" | "color" | "opacity" | "visibility" | "display")
            && let Some(value) = attribute_value(name, text)
        {
            apply(name, &value, style, parent, viewport);
        }
    }
}

fn css_hex(text: &str) -> Option<String> {
    crate::css::Color::from_hex(text).map(|c| colour_text(Color::new(c.r, c.g, c.b, c.a)))
}

/// Puts one more declaration over a computed style.
pub(super) fn apply_one(declaration: &Declaration, style: &mut Style, parent: &Style, viewport: Viewport) {
    let value = substitute(&declaration.value, &style.vars, 0);
    apply(&declaration.property.to_ascii_lowercase(), &value, style, parent, viewport);
}

pub(super) fn easing(value: &Value) -> Option<Easing> {
    match value {
        Value::Keyword(word) => Easing::named(&word.to_ascii_lowercase()),
        Value::Function(name, args) => {
            let numbers: Vec<f32> = args.iter().flat_map(parts).filter_map(number).collect();
            match (name.to_ascii_lowercase().as_str(), numbers.as_slice()) {
                ("cubic-bezier", [x1, y1, x2, y2]) => Some(Easing::Cubic(x1.clamp(0.0, 1.0), *y1, x2.clamp(0.0, 1.0), *y2)),
                ("steps", [count, ..]) => {
                    let at_start = args.iter().flat_map(parts).filter_map(keyword).any(|word| word == "start" || word == "jump-start");
                    Some(Easing::Steps(count.max(1.0) as u32, at_start))
                }
                ("linear", _) => Some(Easing::Linear),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The `animation` and `transition` properties.
fn apply_motion(property: &str, value: &Value, style: &mut Style) {
    let groups = comma_groups(value);
    let word = |group: &Vec<&Value>| group.first().and_then(|value| keyword(value));
    let direction = |word: &str| match word {
        "normal" => Some(Direction::Normal),
        "reverse" => Some(Direction::Reverse),
        "alternate" => Some(Direction::Alternate),
        "alternate-reverse" => Some(Direction::AlternateReverse),
        _ => None,
    };
    let fill = |word: &str| match word {
        "forwards" => Some((false, true)),
        "backwards" => Some((true, false)),
        "both" => Some((true, true)),
        _ => None,
    };
    let count = |value: &Value| if keyword(value).as_deref() == Some("infinite") { Some(f32::INFINITY) } else { number(value) };
    let times = || groups.iter().filter_map(|group| group.first().and_then(|value| animation::time(value))).collect::<Vec<f32>>();
    let easings = || groups.iter().filter_map(|group| group.first().and_then(|value| easing(value))).collect::<Vec<Easing>>();
    let name = |value: &Value| match value {
        Value::Keyword(word) | Value::String(word) => Some(word.clone()),
        _ => None,
    };
    if let Some(part) = property.strip_prefix("transition") {
        let mut lists = style.transitions.as_deref().cloned().unwrap_or_default();
        match part {
            "" => {
                lists = Transitions::default();
                for group in &groups {
                    let mut times = group.iter().filter_map(|value| animation::time(value));
                    lists.durations.push(times.next().unwrap_or(0.0));
                    lists.delays.push(times.next().unwrap_or(0.0));
                    lists.easings.push(group.iter().find_map(|value| easing(value)).unwrap_or(Easing::EASE));
                    let target = group.iter().filter(|value| animation::time(value).is_none() && easing(value).is_none()).find_map(|value| keyword(value)).filter(|word| word != "allow-discrete" && word != "normal");
                    lists.properties.push(target.unwrap_or_else(|| "all".into()));
                }
            }
            "-property" => lists.properties = groups.iter().filter_map(word).collect(),
            "-duration" => lists.durations = times(),
            "-delay" => lists.delays = times(),
            "-timing-function" => lists.easings = easings(),
            _ => return,
        }
        if lists.properties.is_empty() {
            lists.properties.push("all".into());
        }
        let runs = lists.durations.iter().chain(&lists.delays).any(|time| *time > 0.0) && lists.properties != ["none"];
        style.transitions = (runs || part != "" && part != "-property").then(|| Rc::new(lists));
        return;
    }
    let mut lists = style.animations.as_deref().cloned().unwrap_or_default();
    match property.trim_start_matches("animation") {
        "" => {
            lists = Animations::default();
            for group in &groups {
                let mut times = group.iter().filter_map(|value| animation::time(value));
                lists.durations.push(times.next().unwrap_or(0.0));
                lists.delays.push(times.next().unwrap_or(0.0));
                lists.easings.push(group.iter().find_map(|value| easing(value)).unwrap_or(Easing::EASE));
                lists.counts.push(group.iter().find_map(|value| count(value)).unwrap_or(1.0));
                let words: Vec<String> = group.iter().filter_map(|value| keyword(value)).collect();
                lists.directions.push(words.iter().find_map(|word| direction(word)).unwrap_or(Direction::Normal));
                lists.fills.push(words.iter().find_map(|word| fill(word)).unwrap_or((false, false)));
                lists.paused.push(words.iter().any(|word| word == "paused"));
                let known = |value: &&&Value| {
                    animation::time(value).is_some() || easing(value).is_some() || count(value).is_some()
                        || keyword(value).is_some_and(|word| direction(&word).is_some() || fill(&word).is_some() || matches!(word.as_str(), "none" | "running" | "paused"))
                };
                lists.names.push(group.iter().filter(|value| !known(value)).find_map(|value| name(value)).unwrap_or_else(|| "none".into()));
            }
        }
        "-name" => lists.names = groups.iter().filter_map(|group| group.first().and_then(|value| name(value))).collect(),
        "-duration" => lists.durations = times(),
        "-delay" => lists.delays = times(),
        "-timing-function" => lists.easings = easings(),
        "-iteration-count" => lists.counts = groups.iter().filter_map(|group| group.first().and_then(|value| count(value))).collect(),
        "-direction" => lists.directions = groups.iter().filter_map(word).filter_map(|word| direction(&word)).collect(),
        "-fill-mode" => lists.fills = groups.iter().filter_map(word).map(|word| fill(&word).unwrap_or((false, false))).collect(),
        "-play-state" => lists.paused = groups.iter().filter_map(word).map(|word| word == "paused").collect(),
        _ => return,
    }
    style.animations = Some(Rc::new(lists));
}

/// The style of a list item's marker: the item's own with the `::marker` declarations over it.
pub fn marker(own: &[Declaration], item: &Style, viewport: Viewport) -> Style {
    let mut style = item.clone();
    for declaration in own {
        let property = declaration.property.to_ascii_lowercase();
        if property == "color" || property.starts_with("font") {
            apply(&property, &substitute(&declaration.value, &item.vars, 0), &mut style, item, viewport);
        }
    }
    style
}

/// A `counter-reset`, `counter-set` or `counter-increment` value: each counter with its number.
pub fn counters(value: &Value, default: i32) -> Vec<(String, i32)> {
    let mut out: Vec<(String, i32)> = Vec::new();
    for part in parts(value) {
        match (number(part), part) {
            (Some(n), _) => {
                if let Some(last) = out.last_mut() {
                    last.1 = n as i32;
                }
            }
            (None, Value::Keyword(name)) if !name.eq_ignore_ascii_case("none") => out.push((name.clone(), default)),
            _ => {}
        }
    }
    out
}

/// The style a `counter()` names, or decimal.
pub fn counter_style(value: Option<&Value>) -> ListStyle {
    value.and_then(keyword).and_then(|word| ListStyle::named(&word)).unwrap_or(ListStyle::Decimal)
}

fn line_dots(word: &str) -> Option<LineDots> {
    Some(match word {
        "dotted" => LineDots::Dotted,
        "dashed" => LineDots::Dashed,
        "solid" | "double" | "wavy" => LineDots::Solid,
        _ => return None,
    })
}

/// Splits a value at its top-level commas.
fn comma_groups(value: &Value) -> Vec<Vec<&Value>> {
    parts(value).split(|v| matches!(v, Value::Keyword(k) if k == ",")).map(<[&Value]>::to_vec).collect()
}

/// One `background-image` layer.
fn picture(value: &Value, current: Color, font: f32, viewport: Viewport) -> Option<Picture> {
    let (name, args) = match value {
        Value::Function(name, args) => (name.to_ascii_lowercase(), args),
        Value::Keyword(k) if k.eq_ignore_ascii_case("none") => return Some(Picture::None),
        _ => return None,
    };
    if name == "url" {
        return match args.first() {
            Some(Value::String(url)) if !url.is_empty() => Some(Picture::Url(url.clone())),
            _ => None,
        };
    }
    let args: Vec<&Value> = args
        .iter()
        .flat_map(|a| match a {
            Value::Multiple(values) => values.iter().collect::<Vec<_>>(),
            other => vec![other],
        })
        .filter(|a| !matches!(a, Value::Keyword(k) if k == ","))
        .collect();
    if name == "image-set" || name == "-webkit-image-set" {
        return args.iter().find_map(|a| match a {
            Value::String(url) => Some(Picture::Url(url.clone())),
            other => picture(other, current, font, viewport),
        });
    }
    let first = args.iter().position(|a| color(a, current).is_some())?;
    let (setup, colors) = args.split_at(first);
    // An angle is a part of the turn.
    let turns = name.ends_with("conic-gradient");
    let place = |arg: &Value| {
        let part = |a: f32| Len::Fixed { px: 0.0, pct: a / std::f32::consts::TAU * 100.0 };
        turns.then(|| angle(arg).map(part)).flatten().or_else(|| length(arg, font, viewport).filter(|l| !l.is_auto()))
    };
    let mut stops: Vec<Stop> = Vec::new();
    let mut placed = false;
    for arg in colors {
        if let Some(c) = color(arg, current) {
            stops.push(Stop { color: c, at: None });
            placed = false;
        } else if let Some(at) = place(arg)
            && let Some(last) = stops.last_mut()
        {
            // A second place on one colour is a second stop of it.
            if placed {
                let color = last.color;
                stops.push(Stop { color, at: Some(at) });
            } else {
                last.at = Some(at);
                placed = true;
            }
        }
    }
    let repeating = name.contains("repeating-");
    let words: Vec<String> = setup.iter().filter_map(|v| keyword(v)).collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    if name.ends_with("linear-gradient") {
        let towards = |plus: &str, minus: &str| f32::from(has(plus)) - f32::from(has(minus));
        let line = if let Some(a) = setup.iter().find_map(|v| angle(v)) {
            // The prefixed form counts anticlockwise from "to right".
            Line::Angle(if name.starts_with('-') { std::f32::consts::FRAC_PI_2 - a } else { a })
        } else {
            match (towards("right", "left"), towards("bottom", "top")) {
                (0.0, 0.0) => Line::Corner(0.0, 1.0),
                // The prefixed form names where the line starts.
                (x, y) if name.starts_with('-') && !has("to") => Line::Corner(-x, -y),
                (x, y) => Line::Corner(x, y),
            }
        };
        return Some(Picture::Linear { line, stops, repeating });
    }
    if !turns && !name.ends_with("radial-gradient") {
        return None;
    }
    let split = words.iter().any(|w| w == "at").then(|| setup.iter().position(|v| keyword(v).as_deref() == Some("at"))).flatten().unwrap_or(setup.len());
    let (shape, at) = setup.split_at(split);
    let at = position(at.get(1..).unwrap_or(&[]), font, viewport).unwrap_or([Len::Fixed { px: 0.0, pct: 50.0 }; 2]);
    if turns {
        return Some(Picture::Conic { from: shape.iter().find_map(|v| angle(v)).unwrap_or(0.0), at, stops, repeating });
    }
    let sizes: Vec<Len> = shape.iter().filter_map(|v| length(v, font, viewport)).filter(|l| !l.is_auto()).collect();
    let extent = match sizes.as_slice() {
        [r] => Extent::Size(*r, *r),
        [rx, ry, ..] => Extent::Size(*rx, *ry),
        [] if has("closest-side") => Extent::ClosestSide,
        [] if has("farthest-side") => Extent::FarthestSide,
        [] if has("closest-corner") => Extent::ClosestCorner,
        [] => Extent::FarthestCorner,
    };
    Some(Picture::Radial { circle: has("circle") || sizes.len() == 1, extent, at, stops, repeating })
}

/// A `background-position` / `object-position` value: one to four parts.
fn position(values: &[&Value], font: f32, viewport: Viewport) -> Option<[Len; 2]> {
    let percent = |pct: f32| Len::Fixed { px: 0.0, pct };
    let mut axes: [Option<Len>; 2] = [None, None];
    let mut pending_center = 0;
    // The last edge word: an offset after it moves inwards from that edge.
    let mut edge: Option<(usize, bool)> = None;
    for value in values {
        match keyword(value).as_deref() {
            Some("center") => {
                pending_center += 1;
                edge = None;
            }
            Some(word @ ("left" | "right" | "top" | "bottom")) => {
                let axis = usize::from(matches!(word, "top" | "bottom"));
                let far = matches!(word, "right" | "bottom");
                axes[axis] = Some(percent(if far { 100.0 } else { 0.0 }));
                edge = Some((axis, far));
            }
            _ => {
                let offset = length(value, font, viewport).filter(|l| !l.is_auto())?;
                let Len::Fixed { px, pct } = offset else { return None };
                match edge.take() {
                    // `right 10px` is an offset from the edge, `left 20%` in a pair is the other axis.
                    Some((axis, far)) if values.len() > 2 => axes[axis] = Some(if far { Len::Fixed { px: -px, pct: 100.0 - pct } } else { offset }),
                    _ if axes[0].is_none() && pending_center == 0 => axes[0] = Some(offset),
                    _ => axes[1] = Some(offset),
                }
            }
        }
    }
    (!values.is_empty()).then(|| axes.map(|a| a.unwrap_or(percent(50.0))))
}

fn background_size(values: &[&Value], font: f32, viewport: Viewport) -> Option<Size> {
    match values.first().and_then(|v| keyword(v)).as_deref() {
        Some("cover") => Some(Size::Cover),
        Some("contain") => Some(Size::Contain),
        _ => {
            let w = values.first().and_then(|v| length(v, font, viewport))?;
            Some(Size::Lengths(w, values.get(1).and_then(|v| length(v, font, viewport)).unwrap_or(Len::Auto)))
        }
    }
}

fn background_repeat(values: &[&Value]) -> Option<[bool; 2]> {
    let words: Vec<String> = values.iter().filter_map(|v| keyword(v)).collect();
    let one = |w: &str| match w {
        "repeat" | "round" | "space" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["repeat-x"] => Some([true, false]),
        ["repeat-y"] => Some([false, true]),
        [a] => one(a).map(|a| [a, a]),
        [a, b] => Some([one(a)?, one(b)?]),
        _ => None,
    }
}

/// The picture layers of a `background` shorthand.
fn background_layers(value: &Value, current: Color, font: f32, viewport: Viewport) -> Option<Layers> {
    let mut layers = Layers::default();
    for group in comma_groups(value) {
        let mut shown = Picture::None;
        let mut repeat: Vec<&Value> = Vec::new();
        let mut place: Vec<&Value> = Vec::new();
        let mut size: Vec<&Value> = Vec::new();
        let mut after_slash = false;
        for part in group {
            if let Some(p) = picture(part, current, font, viewport) {
                shown = p;
                continue;
            }
            match keyword(part).as_deref() {
                Some("/") => after_slash = true,
                Some("repeat" | "no-repeat" | "repeat-x" | "repeat-y" | "round" | "space") => {
                    repeat.push(part);
                    after_slash = false;
                }
                Some("scroll" | "fixed" | "local" | "border-box" | "padding-box" | "content-box" | "text") => after_slash = false,
                Some("left" | "right" | "top" | "bottom" | "center") => place.push(part),
                Some("cover" | "contain") => size.push(part),
                _ if color(part, current).is_none() && length(part, font, viewport).is_some() => {
                    if after_slash { size.push(part) } else { place.push(part) }
                }
                _ => {}
            }
        }
        layers.pictures.push(shown);
        layers.repeats.push(background_repeat(&repeat).unwrap_or([true; 2]));
        layers.positions.push(position(&place, font, viewport).unwrap_or([Len::ZERO; 2]));
        layers.sizes.push(background_size(&size, font, viewport).unwrap_or(Size::AUTO));
    }
    layers.pictures.iter().any(|p| *p != Picture::None).then_some(layers)
}

/// The shadows of `box-shadow`, topmost first.
fn box_shadows(value: &Value, current: Color, font: f32, viewport: Viewport) -> Vec<Shadow> {
    let mut out = Vec::new();
    for group in comma_groups(value) {
        let mut lengths = Vec::new();
        let mut shade = None;
        let mut inset = false;
        for part in group {
            if keyword(part).as_deref() == Some("inset") {
                inset = true;
            } else if let Some(c) = color(part, current) {
                shade = Some(c);
            } else if let Some(px) = length(part, font, viewport).and_then(|l| l.resolve(0.0)) {
                lengths.push(px);
            }
        }
        let shade = shade.unwrap_or(current);
        if lengths.len() >= 2 && shade.a > 0 {
            let at = |i: usize| lengths.get(i).copied().unwrap_or(0.0);
            out.push(Shadow { x: at(0), y: at(1), blur: at(2).max(0.0), spread: at(3), color: shade, inset });
        }
    }
    out
}

/// One function of a `transform` list, as a 2D operation (3D functions are flattened: `translateZ`
/// and `perspective` contribute nothing).
#[derive(Clone, Debug, PartialEq)]
pub enum TransformOp {
    Translate(Len, Len),
    Scale(f32, f32),
    /// Clockwise, in radians.
    Rotate(f32),
    /// Skew angles along x and along y, in radians.
    Skew(f32, f32),
    Matrix([f32; 6]),
}

/// An angle in radians: `45deg`, `0.5rad`, `0.25turn`, `100grad`, or a bare `0`.
fn angle(value: &Value) -> Option<f32> {
    let text = match value {
        Value::Keyword(text) => text.to_ascii_lowercase(),
        Value::Length(n, Unit::Px) if *n == 0.0 => return Some(0.0),
        _ => return None,
    };
    let tau = std::f32::consts::TAU;
    if let Some(n) = text.strip_suffix("deg") {
        n.parse::<f32>().ok().map(|n| n.to_radians())
    } else if let Some(n) = text.strip_suffix("grad") {
        n.parse::<f32>().ok().map(|n| n / 400.0 * tau)
    } else if let Some(n) = text.strip_suffix("turn") {
        n.parse::<f32>().ok().map(|n| n * tau)
    } else if let Some(n) = text.strip_suffix("rad") {
        n.parse::<f32>().ok()
    } else {
        text.parse::<f32>().ok().filter(|n| *n == 0.0).map(|_| 0.0)
    }
}

/// The 2D operations of a `transform` list, in order.
fn transform_ops(value: &Value, font: f32, viewport: Viewport) -> Vec<TransformOp> {
    let functions: Vec<&Value> = match value {
        Value::Multiple(parts) => parts.iter().collect(),
        Value::Function(..) => vec![value],
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for function in functions {
        let Value::Function(name, args) = function else { continue };
        let lens: Vec<Len> = args.iter().filter_map(|a| length(a, font, viewport).or_else(|| number(a).filter(|n| *n == 0.0).map(|_| Len::ZERO))).collect();
        let nums: Vec<f32> = args.iter().filter_map(number).collect();
        let angles: Vec<f32> = args.iter().filter_map(angle).collect();
        let zero = Len::ZERO;
        let op = match name.to_ascii_lowercase().as_str() {
            "translate" | "translate3d" => Some(TransformOp::Translate(lens.first().copied().unwrap_or(zero), lens.get(1).copied().unwrap_or(zero))),
            "translatex" => Some(TransformOp::Translate(lens.first().copied().unwrap_or(zero), zero)),
            "translatey" => Some(TransformOp::Translate(zero, lens.first().copied().unwrap_or(zero))),
            "scale" | "scale3d" => {
                let sx = nums.first().copied().unwrap_or(1.0);
                Some(TransformOp::Scale(sx, nums.get(1).copied().unwrap_or(sx)))
            }
            "scalex" => Some(TransformOp::Scale(nums.first().copied().unwrap_or(1.0), 1.0)),
            "scaley" => Some(TransformOp::Scale(1.0, nums.first().copied().unwrap_or(1.0))),
            "rotate" | "rotatez" => Some(TransformOp::Rotate(angles.first().copied().unwrap_or(0.0))),
            "skew" => Some(TransformOp::Skew(angles.first().copied().unwrap_or(0.0), angles.get(1).copied().unwrap_or(0.0))),
            "skewx" => Some(TransformOp::Skew(angles.first().copied().unwrap_or(0.0), 0.0)),
            "skewy" => Some(TransformOp::Skew(0.0, angles.first().copied().unwrap_or(0.0))),
            "matrix" if nums.len() == 6 => Some(TransformOp::Matrix([nums[0], nums[1], nums[2], nums[3], nums[4], nums[5]])),
            _ => None,
        };
        out.extend(op);
    }
    out
}

/// `transform-origin`: keywords (`left`, `center`, `right`, `top`, `bottom`) and lengths, x then y.
fn transform_origin(value: &Value, font: f32, viewport: Viewport) -> [Len; 2] {
    let tokens: Vec<&Value> = match value {
        Value::Multiple(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let mut origin = [Len::Fixed { px: 0.0, pct: 50.0 }; 2];
    let mut next_axis = 0;
    // A third length is the depth, which a flat page does not have.
    for token in tokens.into_iter().take(2) {
        let fraction = |word: &str| match word {
            "left" | "top" => Some(Len::Fixed { px: 0.0, pct: 0.0 }),
            "center" => Some(Len::Fixed { px: 0.0, pct: 50.0 }),
            "right" | "bottom" => Some(Len::Fixed { px: 0.0, pct: 100.0 }),
            _ => None,
        };
        let (axis, len) = match token {
            Value::Keyword(word) => {
                let word = word.to_ascii_lowercase();
                let Some(len) = fraction(&word) else { continue };
                let axis = match word.as_str() {
                    "top" | "bottom" => 1,
                    "left" | "right" => 0,
                    _ => next_axis,
                };
                (axis, len)
            }
            other => match length(other, font, viewport) {
                Some(len) => (next_axis, len),
                None => continue,
            },
        };
        origin[axis] = len;
        next_axis = 1 - axis;
    }
    origin
}

/// The summed translations of a `transform` list. Other transform functions
/// (scale, rotate, matrix) are not drawn yet and contribute nothing.
fn transform_translation(value: &Value, font: f32, viewport: Viewport) -> [Len; 2] {
    let functions: Vec<&Value> = match value {
        Value::Multiple(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let add = |a: Len, b: Len| match (a, b) {
        (Len::Fixed { px, pct }, Len::Fixed { px: px2, pct: pct2 }) => Len::Fixed { px: px + px2, pct: pct + pct2 },
        _ => a,
    };
    let mut out = [Len::ZERO; 2];
    for function in functions {
        let Value::Function(name, args) = function else { continue };
        let args: Vec<Len> = args.iter().filter_map(|a| length(a, font, viewport).or_else(|| number(a).filter(|n| *n == 0.0).map(|_| Len::ZERO))).collect();
        let first = args.first().copied().unwrap_or(Len::ZERO);
        match name.to_ascii_lowercase().as_str() {
            "translate" | "translate3d" => {
                out[0] = add(out[0], first);
                out[1] = add(out[1], args.get(1).copied().unwrap_or(Len::ZERO));
            }
            "translatex" => out[0] = add(out[0], first),
            "translatey" => out[1] = add(out[1], first),
            _ => {}
        }
    }
    out
}

/// The names in `[first second]`.
fn line_names(value: &Value) -> Option<impl Iterator<Item = Rc<str>> + '_> {
    match value {
        Value::Keyword(k) => Some(k.strip_prefix('[')?.trim_end_matches(']').split_whitespace().map(Rc::from)),
        _ => None,
    }
}

/// A `grid-template-*` track list: lengths, `fr`, `auto`, `min-content`,
/// `max-content`, `minmax()`, `fit-content()` and `repeat()`, with line names.
fn track_list(value: &Value, len: &dyn Fn(&Value) -> Option<Len>) -> Tracks {
    fn one(value: &Value, len: &dyn Fn(&Value) -> Option<Len>) -> Option<Track> {
        match value {
            Value::Keyword(k) => {
                let k = k.to_ascii_lowercase();
                if let Some(fr) = k.strip_suffix("fr") {
                    return fr.parse().ok().map(Track::Fr);
                }
                match k.as_str() {
                    "auto" => Some(Track::Auto),
                    "min-content" => Some(Track::MinContent),
                    "max-content" => Some(Track::MaxContent),
                    _ => len(value).map(Track::Fixed),
                }
            }
            Value::Function(name, args) if name.eq_ignore_ascii_case("minmax") && args.len() >= 2 => {
                Some(Track::MinMax(Box::new(one(&args[0], len)?), Box::new(one(&args[args.len() - 1], len)?)))
            }
            Value::Function(name, args) if name.eq_ignore_ascii_case("fit-content") => Some(Track::Fit(len(args.first()?)?)),
            other => len(other).map(Track::Fixed),
        }
    }
    let mut tracks = Tracks::default();
    for part in parts(value) {
        if let Some(names) = line_names(part) {
            let (at, after) = (tracks.list.len(), tracks.auto_repeat.is_some());
            tracks.names.extend(names.map(|name| (at, name, after)));
            continue;
        }
        match part {
            Value::Function(name, args) if name.eq_ignore_ascii_case("repeat") && !args.is_empty() => {
                let mut inner: Vec<Track> = Vec::new();
                let mut names: Vec<(usize, Rc<str>)> = Vec::new();
                for part in args[1..].iter().flat_map(parts) {
                    match line_names(part) {
                        Some(found) => names.extend(found.map(|name| (inner.len(), name))),
                        None => inner.extend(one(part, len)),
                    }
                }
                if inner.is_empty() {
                    continue;
                }
                match &args[0] {
                    Value::Keyword(k) if k.eq_ignore_ascii_case("auto-fill") || k.eq_ignore_ascii_case("auto-fit") => {
                        tracks.auto_repeat = Some(Repeat { at: tracks.list.len(), tracks: inner, names, fit: k.eq_ignore_ascii_case("auto-fit") });
                    }
                    count => {
                        let n = number(count).unwrap_or(1.0).clamp(1.0, 1000.0) as usize;
                        let after = tracks.auto_repeat.is_some();
                        for _ in 0..n {
                            let at = tracks.list.len();
                            tracks.names.extend(names.iter().map(|(line, name)| (at + line, Rc::clone(name), after)));
                            tracks.list.extend(inner.iter().cloned());
                        }
                    }
                }
            }
            other => tracks.list.extend(one(other, len)),
        }
    }
    tracks
}

/// The parts of a value between its `/`s.
fn split_slashes(value: &Value) -> Vec<Vec<Value>> {
    let mut sides = vec![Vec::new()];
    for part in parts(value) {
        match part {
            Value::Keyword(k) if k == "/" => sides.push(Vec::new()),
            other => sides.last_mut().expect("there is a side").push(other.clone()),
        }
    }
    sides
}

/// Rows of cell names from quoted strings (`"a b" "c d"`), in source order.
fn grid_area_rows(value: Value) -> Vec<Vec<String>> {
    parts(&value).into_iter().filter_map(|part| match part {
        Value::String(text) => Some(text.split_whitespace().map(str::to_string).collect()),
        _ => None,
    }).collect()
}

/// `grid-template: "areas" track-size ... / columns`: rows and columns with their areas.
fn grid_template(value: &Value, len: &dyn Fn(&Value) -> Option<Len>) -> (Tracks, Tracks, Vec<Vec<String>>) {
    let sides = split_slashes(value);
    let mut rows: Vec<Value> = Vec::new();
    let mut areas = Vec::new();
    // Each row of areas has a track; one without a size is `auto`.
    let mut unsized_row = false;
    for part in &sides[0] {
        if let Value::String(text) = part {
            if std::mem::replace(&mut unsized_row, true) {
                rows.push(Value::Keyword("auto".into()));
            }
            areas.push(text.split_whitespace().map(str::to_string).collect());
        } else {
            unsized_row &= line_names(part).is_some();
            rows.push(part.clone());
        }
    }
    if unsized_row {
        rows.push(Value::Keyword("auto".into()));
    }
    let columns = sides.get(1).cloned().unwrap_or_default();
    (track_list(&Value::Multiple(rows), len), track_list(&Value::Multiple(columns), len), areas)
}

impl Style {
    /// The named areas of the grid: each name with its rows and its columns.
    pub fn named_areas(&self) -> Vec<(&str, std::ops::Range<usize>, std::ops::Range<usize>)> {
        let mut out: Vec<(&str, std::ops::Range<usize>, std::ops::Range<usize>)> = Vec::new();
        for (r, row) in self.grid_areas.iter().enumerate() {
            for (c, cell) in row.iter().enumerate().filter(|(_, cell)| !cell.starts_with('.')) {
                match out.iter_mut().find(|(name, ..)| name == cell) {
                    Some((_, rows, columns)) => {
                        *rows = rows.start.min(r)..rows.end.max(r + 1);
                        *columns = columns.start.min(c)..columns.end.max(c + 1);
                    }
                    None => out.push((cell, r..r + 1, c..c + 1)),
                }
            }
        }
        out
    }
}

/// One side of a grid placement: `3`, `-1`, `span 2`, `name`, `name 2`, `auto`.
fn grid_line(side: &[Value]) -> GridLine {
    let words: Vec<&str> = side.iter().filter_map(|value| if let Value::Keyword(k) = value { Some(k.as_str()) } else { None }).collect();
    let span = words.iter().any(|word| word.eq_ignore_ascii_case("span"));
    let number = words.iter().find_map(|word| word.parse::<i32>().ok()).or_else(|| side.iter().find_map(|value| if matches!(value, Value::Function(..)) { number(value).map(|n| n.round() as i32) } else { None }));
    let name = words.iter().find(|word| !word.eq_ignore_ascii_case("span") && !word.eq_ignore_ascii_case("auto") && word.parse::<f32>().is_err()).map(|word| Rc::from(*word));
    match (span, number, name) {
        (true, number, name) => GridLine::Span(number.unwrap_or(1).max(1) as u32, name),
        (false, Some(number), name) if number != 0 => GridLine::At(number, name),
        (false, None, Some(name)) => GridLine::Named(name),
        _ => GridLine::Auto,
    }
}

/// A side left out is the one opposite it when that is a name.
fn opposite(line: &GridLine) -> GridLine {
    if matches!(line, GridLine::Named(_)) { line.clone() } else { GridLine::Auto }
}

/// How an item sits across its cell; `None` for `auto` and `normal`.
fn across_items(word: &str) -> Option<Items> {
    match word {
        "auto" | "normal" | "legacy" => None,
        "left" => Some(Items::Start),
        "right" => Some(Items::End),
        word => items(word),
    }
}

fn has_reference(value: &Value) -> bool {
    match value {
        Value::Variable(_) => true,
        Value::Function(name, args) => name == "var" || args.iter().any(has_reference),
        Value::Multiple(values) => values.iter().any(has_reference),
        _ => false,
    }
}

/// Whether `value` leads back to the custom property `target` through `var()` references. Those
/// followed go in `seen`: properties that repeat each other have ways without end between them.
fn refers_to<'a>(value: Option<&'a Value>, target: &str, vars: &'a Vars, seen: &mut HashSet<&'a str>) -> bool {
    let Some(value) = value else { return false };
    let mut through = |name: &'a str, seen: &mut HashSet<&'a str>| name == target || (seen.len() < 1_000 && seen.insert(name) && refers_to(vars.get(name), target, vars, seen));
    match value {
        Value::Variable(name) => through(name, seen),
        Value::Function(name, args) => {
            (name == "var" && matches!(args.first(), Some(Value::Keyword(name)) if through(name, seen))) || args.iter().any(|a| refers_to(Some(a), target, vars, seen))
        }
        Value::Multiple(values) => values.iter().any(|v| refers_to(Some(v), target, vars, seen)),
        _ => false,
    }
}

/// Values one substitution may write, counting long texts for more: variables that repeat each
/// other grow without end otherwise.
const LARGEST_SUBSTITUTION: usize = 100_000;

thread_local!(static LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// Replaces `var(--x)` references, depth-limited against cycles. What gets too large is invalid.
pub(super) fn substitute(value: &Value, vars: &Vars, depth: u8) -> Value {
    if depth > 0 {
        return replaced(value, vars, depth);
    }
    LEFT.set(LARGEST_SUBSTITUTION);
    let value = replaced(value, vars, 0);
    if LEFT.get() == 0 { Value::None } else { value }
}

fn replaced(value: &Value, vars: &Vars, depth: u8) -> Value {
    let size = match value {
        Value::Keyword(text) | Value::String(text) | Value::Variable(text) => 1 + text.len() / 64,
        _ => 1,
    };
    LEFT.set(LEFT.get().saturating_sub(size));
    if LEFT.get() == 0 {
        return Value::None;
    }
    if depth > 8 {
        return value.clone();
    }
    match value {
        Value::Variable(name) => vars
            .get(name)
            .map(|v| substitute(v, vars, depth + 1))
            .unwrap_or(Value::None),
        Value::Function(name, args) if name == "var" => {
            let found = match args.first() {
                Some(Value::Keyword(name)) => vars.get(name).cloned(),
                _ => None,
            };
            match found {
                Some(v) => substitute(&v, vars, depth + 1),
                None => {
                    let fallback: Vec<Value> = args.iter().skip(1).cloned().collect();
                    match fallback.len() {
                        0 => Value::None,
                        1 => substitute(&fallback[0], vars, depth + 1),
                        _ => substitute(&Value::Multiple(fallback), vars, depth + 1),
                    }
                }
            }
        }
        Value::Multiple(values) => {
            let mut out = Vec::new();
            for v in values {
                match substitute(v, vars, depth + 1) {
                    Value::Multiple(inner) => out.extend(inner),
                    // An empty custom property contributes nothing.
                    Value::None => {}
                    other => out.push(other),
                }
            }
            if out.len() == 1 { out.pop().unwrap_or(Value::None) } else { Value::Multiple(out) }
        }
        Value::Function(name, args) => Value::Function(
            name.clone(),
            args.iter().map(|a| substitute(a, vars, depth + 1)).collect(),
        ),
        other => other.clone(),
    }
}

/// The value's space-separated parts.
fn parts(value: &Value) -> Vec<&Value> {
    match value {
        Value::Multiple(values) => values.iter().collect(),
        Value::None => Vec::new(),
        other => vec![other],
    }
}

fn keyword(value: &Value) -> Option<String> {
    match value {
        Value::Keyword(k) => Some(k.to_ascii_lowercase()),
        _ => None,
    }
}

/// A CSS length written as text, in pixels, percentages against the viewport's width.
pub(crate) fn length_text(text: &str, width: f32, height: f32) -> Option<f32> {
    let rules = super::parse_css(&format!("a{{width:{text}}}"));
    let Some(crate::css::rules::Rule::StyleRule { declarations, .. }) = rules.first() else { return None };
    length(&declarations.first()?.value, ROOT_FONT, Viewport { width, height })?.resolve(width)
}

/// A length in pixels or percent, `em` against `font`.
pub(super) fn length(value: &Value, font: f32, viewport: Viewport) -> Option<Len> {
    Some(match value {
        Value::Length(n, unit) => match unit {
            Unit::Px => Len::px(*n),
            Unit::Em => Len::px(n * font),
            Unit::Rem => Len::px(n * REM.with(std::cell::Cell::get)),
            Unit::Percent => Len::Fixed { px: 0.0, pct: *n },
            Unit::Vw => Len::px(n * viewport.width / 100.0),
            Unit::Vh => Len::px(n * viewport.height / 100.0),
            Unit::Vmin => Len::px(n * viewport.width.min(viewport.height) / 100.0),
            Unit::Vmax => Len::px(n * viewport.width.max(viewport.height) / 100.0),
        },
        Value::Keyword(k) => {
            let k = k.to_ascii_lowercase();
            if k == "auto" {
                Len::Auto
            } else if let Some(n) = k.strip_suffix("pt").and_then(|n| n.parse::<f32>().ok()) {
                Len::px(n * 4.0 / 3.0)
            } else if let Some(n) = k.strip_suffix("ch").and_then(|n| n.parse::<f32>().ok()) {
                Len::px(n * font * 0.5)
            } else if let Some(n) = k.strip_suffix("ex").and_then(|n| n.parse::<f32>().ok()) {
                Len::px(n * font * 0.5)
            } else if let Some(n) = k.strip_suffix("dvh").or_else(|| k.strip_suffix("svh")).or_else(|| k.strip_suffix("lvh")).and_then(|n| n.parse::<f32>().ok()) {
                Len::px(n * viewport.height / 100.0)
            } else if let Some(n) = k.strip_suffix("dvw").or_else(|| k.strip_suffix("svw")).and_then(|n| n.parse::<f32>().ok()) {
                Len::px(n * viewport.width / 100.0)
            } else if k == "0" {
                Len::ZERO
            } else {
                return None;
            }
        }
        Value::Function(name, args) => match name.to_ascii_lowercase().as_str() {
            name => match math(name, args, font, viewport)? {
                CalcTerm::Len(len) => len,
                CalcTerm::Num(n) => Len::px(n),
            },
        },
        _ => return None,
    })
}

/// One operand of `calc()`: a length or a plain number.
#[derive(Clone, Copy)]
enum CalcTerm {
    Len(Len),
    Num(f32),
}

/// A math function. The parser drops its commas: they are where two operands meet.
fn math(name: &str, args: &[Value], font: f32, viewport: Viewport) -> Option<CalcTerm> {
    let operator = |value: &Value| matches!(value, Value::Keyword(k) if matches!(k.as_str(), "+" | "-" | "*" | "/"));
    if matches!(name, "" | "calc") {
        return calc_term(args, font, viewport);
    }
    let (how, args) = match args {
        [Value::Keyword(how), rest @ ..] if name == "round" && matches!(how.as_str(), "nearest" | "up" | "down" | "to-zero") => (how.as_str(), rest),
        _ => ("", args),
    };
    if !matches!(name, "min" | "max" | "clamp" | "round" | "mod" | "rem" | "abs" | "sign") {
        return None;
    }
    let mut start = 0;
    let mut terms = Vec::new();
    for at in 1..=args.len() {
        if at == args.len() || !(operator(&args[at - 1]) || operator(&args[at])) {
            let part = &args[start..at];
            let none = name == "clamp" && matches!(part, [Value::Keyword(k)] if k == "none");
            terms.push(if none { None } else { Some(calc_term(part, font, viewport)?) });
            start = at;
        }
    }
    let pick = |a: CalcTerm, b: CalcTerm, smaller: bool| match (a, b) {
        (CalcTerm::Num(a), CalcTerm::Num(b)) => CalcTerm::Num(if smaller { a.min(b) } else { a.max(b) }),
        (a, b) => CalcTerm::Len(a.length().pick(b.length(), smaller)),
    };
    match (name, terms.as_slice()) {
        ("min" | "max", _) => terms.into_iter().flatten().reduce(|a, b| pick(a, b, name == "min")),
        ("clamp", &[least, Some(wanted), most]) => {
            let below = most.map_or(wanted, |most| pick(wanted, most, true));
            Some(least.map_or(below, |least| pick(below, least, false)))
        }
        ("abs" | "sign", &[Some(term)]) => {
            let n = term.fixed()?;
            Some(match term {
                CalcTerm::Len(_) if name == "abs" => CalcTerm::Len(Len::px(n.abs())),
                _ if name == "abs" => CalcTerm::Num(n.abs()),
                _ => CalcTerm::Num(if n == 0.0 { 0.0 } else { n.signum() }),
            })
        }
        ("round" | "mod" | "rem", &[Some(term), step]) => {
            let (value, step) = (term.fixed()?, step?.fixed()?);
            if step == 0.0 {
                return None;
            }
            let steps = value / step;
            let n = match (name, how) {
                ("mod", _) => value - step * steps.floor(),
                ("rem", _) => value % step,
                (_, "up") => steps.ceil() * step,
                (_, "down") => steps.floor() * step,
                (_, "to-zero") => steps.trunc() * step,
                _ => (steps + 0.5).floor() * step,
            };
            Some(if matches!(term, CalcTerm::Num(_)) { CalcTerm::Num(n) } else { CalcTerm::Len(Len::px(n)) })
        }
        _ => None,
    }
}

impl CalcTerm {
    fn length(self) -> Len {
        match self {
            CalcTerm::Len(len) => len,
            CalcTerm::Num(n) => Len::px(n),
        }
    }

    /// Its number or pixels, when no percentage is in it.
    fn fixed(self) -> Option<f32> {
        match self {
            CalcTerm::Num(n) => Some(n),
            CalcTerm::Len(len) if !len.has_percent() => len.resolve(0.0),
            CalcTerm::Len(_) => None,
        }
    }

    fn scaled(self, by: f32) -> Self {
        match self {
            CalcTerm::Num(n) => CalcTerm::Num(n * by),
            CalcTerm::Len(Len::Fixed { px, pct }) => CalcTerm::Len(Len::Fixed { px: px * by, pct: pct * by }),
            CalcTerm::Len(len @ Len::Limits(_)) => {
                let [least, wanted, most] = len.limits().map(|[px, pct]| [px * by, pct * by]);
                CalcTerm::Len(if by > 0.0 {
                    Len::within([least, wanted, most])
                } else if by < 0.0 {
                    Len::within([most, wanted, least])
                } else {
                    Len::ZERO
                })
            }
            CalcTerm::Len(Len::Auto) => self,
        }
    }

    fn plus(self, other: Self) -> Self {
        let (a, b) = match (self, other) {
            (CalcTerm::Num(a), CalcTerm::Num(b)) => return CalcTerm::Num(a + b),
            (a, b) => (a.length(), b.length()),
        };
        CalcTerm::Len(match (a, b) {
            (Len::Fixed { px, pct }, Len::Fixed { px: px2, pct: pct2 }) => Len::Fixed { px: px + px2, pct: pct + pct2 },
            (limits @ Len::Limits(_), Len::Fixed { px, pct }) | (Len::Fixed { px, pct }, limits @ Len::Limits(_)) => {
                Len::within(limits.limits().map(|[px2, pct2]| [px + px2, if px2.is_infinite() { 0.0 } else { pct + pct2 }]))
            }
            (a, _) => a,
        })
    }
}

/// Evaluates a `calc()` argument list. A parenthesised group made of plain numbers stays a number
/// (`(0.9 * 16)` in `1rem / (0.9 * 16)`), so a length divided by it is still a length.
fn calc_term(args: &[Value], font: f32, viewport: Viewport) -> Option<CalcTerm> {
    let mut sum: Option<CalcTerm> = None;
    let mut current: Option<CalcTerm> = None;
    let mut sign = 1.0f32;
    let mut pending: Option<char> = None;
    let flush = |current: Option<CalcTerm>, sign: f32, sum: &mut Option<CalcTerm>| {
        if let Some(term) = current {
            let term = term.scaled(sign);
            *sum = Some(sum.map_or(term, |sum| sum.plus(term)));
        }
    };
    for arg in args {
        let term = match arg {
            Value::Keyword(k) if k == "+" || k == "-" => {
                flush(current.take(), sign, &mut sum);
                sign = if k == "-" { -1.0 } else { 1.0 };
                continue;
            }
            Value::Keyword(k) if k == "*" || k == "/" => {
                pending = k.chars().next();
                continue;
            }
            Value::Function(name, inner) => math(&name.to_ascii_lowercase(), inner, font, viewport)?,
            Value::Multiple(inner) => calc_term(inner, font, viewport)?,
            Value::Keyword(k) if let Some(n) = k.parse().ok().or(match k.to_ascii_lowercase().as_str() {
                "pi" => Some(std::f32::consts::PI),
                "e" => Some(std::f32::consts::E),
                "infinity" => Some(1.0e6),
                _ => None,
            }) => CalcTerm::Num(n),
            other => match length(other, font, viewport)? {
                Len::Auto => return None,
                len => CalcTerm::Len(len),
            },
        };
        current = Some(match (current, pending.take(), term) {
            (None, _, term) => term,
            (Some(term), Some('*'), CalcTerm::Num(n)) | (Some(CalcTerm::Num(n)), Some('*'), term) => term.scaled(n),
            (Some(term), Some('/'), CalcTerm::Num(n)) if n != 0.0 => term.scaled(1.0 / n),
            (Some(previous), None, term) => {
                // A space-separated `-10px` after a term.
                flush(Some(previous), sign, &mut sum);
                sign = 1.0;
                term
            }
            _ => return None,
        });
    }
    flush(current, sign, &mut sum);
    sum
}

fn number(value: &Value) -> Option<f32> {
    match value {
        Value::Keyword(k) => k.parse().ok(),
        Value::Length(n, Unit::Px) if *n == 0.0 => Some(0.0),
        Value::Length(n, Unit::Percent) => Some(n / 100.0),
        Value::Function(name, args) => match math(&name.to_ascii_lowercase(), args, 0.0, Viewport { width: 0.0, height: 0.0 })? {
            CalcTerm::Num(n) => Some(n),
            CalcTerm::Len(_) => None,
        },
        _ => None,
    }
}

/// A colour written on its own, as in an attribute; `currentColor` is black.
pub fn parse_colour(text: &str) -> Option<Color> {
    let sheet = crate::css::parser::CssParser::new(format!("a{{color:{text}}}")).parse();
    let value = sheet.style_rules().into_iter().find_map(|rule| match rule {
        crate::css::rules::Rule::StyleRule { declarations, .. } => declarations.first().map(|d| d.value.clone()),
        _ => None,
    })?;
    color(&value, Color::new(0, 0, 0, 255))
}

/// A color, with `currentColor` as `current`.
pub fn color(value: &Value, current: Color) -> Option<Color> {
    match value {
        Value::Color(c) => Some(Color::new(c.r, c.g, c.b, c.a)),
        Value::Keyword(k) => {
            let k = k.to_ascii_lowercase();
            if k == "currentcolor" {
                return Some(current);
            }
            named(&k).or_else(|| crate::css::Color::from_named(&k).map(|c| Color::new(c.r, c.g, c.b, c.a)))
        }
        Value::Function(name, args) => {
            let numbers: Vec<f32> = args
                .iter()
                .filter_map(|a| match a {
                    Value::Keyword(k) if k != "/" && k != "," => k.parse::<f32>().ok(),
                    Value::Length(n, Unit::Percent) => Some(*n / 100.0 * 255.0),
                    Value::Length(n, _) => Some(*n),
                    _ => None,
                })
                .collect();
            let channel = |v: f32| v.round().clamp(0.0, 255.0) as u8;
            let alpha = |i: usize| -> u8 {
                match args.iter().filter(|a| !matches!(a, Value::Keyword(k) if k == "," || k == "/")).nth(i) {
                    Some(Value::Length(n, Unit::Percent)) => channel(n / 100.0 * 255.0),
                    Some(Value::Keyword(k)) => k.parse::<f32>().map(|a| channel(a * 255.0)).unwrap_or(255),
                    Some(Value::Length(n, _)) => channel(n * 255.0),
                    _ => 255,
                }
            };
            match name.to_ascii_lowercase().as_str() {
                "rgb" | "rgba" if numbers.len() >= 3 => Some(Color::new(channel(numbers[0]), channel(numbers[1]), channel(numbers[2]), alpha(3))),
                "hsl" | "hsla" if numbers.len() >= 3 => {
                    // Percent arguments arrive scaled to 0..255 above.
                    let (h, s, l) = (numbers[0], numbers[1] / 255.0, numbers[2] / 255.0);
                    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
                    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
                    let m = l - c / 2.0;
                    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
                        0 => (c, x, 0.0),
                        1 => (x, c, 0.0),
                        2 => (0.0, c, x),
                        3 => (0.0, x, c),
                        4 => (x, 0.0, c),
                        _ => (c, 0.0, x),
                    };
                    Some(Color::new(channel((r + m) * 255.0), channel((g + m) * 255.0), channel((b + m) * 255.0), alpha(3)))
                }
                "color-mix" => color_mix(args, current),
                space @ ("oklch" | "oklab" | "lab" | "lch" | "hwb") => {
                    let (c, a) = components(args)?;
                    let [r, g, b] = match space {
                        "oklab" => oklab_to_srgb(c[0].unit(1.0), c[1].unit(0.4), c[2].unit(0.4)),
                        "oklch" => {
                            let (l, chroma, hue) = (c[0].unit(1.0), c[1].unit(0.4), c[2].value.to_radians());
                            oklab_to_srgb(l, chroma * hue.cos(), chroma * hue.sin())
                        }
                        "lab" => lab_to_srgb(c[0].unit(100.0), c[1].unit(125.0), c[2].unit(125.0)),
                        "lch" => {
                            let (l, chroma, hue) = (c[0].unit(100.0), c[1].unit(150.0), c[2].value.to_radians());
                            lab_to_srgb(l, chroma * hue.cos(), chroma * hue.sin())
                        }
                        _ => {
                            // hwb(h w b): an hsl hue diluted with white and black.
                            let (h, w, bk) = (c[0].value, c[1].unit(100.0) / 100.0, c[2].unit(100.0) / 100.0);
                            if w + bk >= 1.0 {
                                let gray = w / (w + bk);
                                [gray, gray, gray]
                            } else {
                                let hue = |n: f32| {
                                    let k = (n + h / 30.0).rem_euclid(12.0);
                                    0.5 - 0.5 * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
                                };
                                [hue(0.0), hue(8.0), hue(4.0)].map(|v| v * (1.0 - w - bk) + w)
                            }
                        }
                    };
                    Some(Color::new(unit_channel(r), unit_channel(g), unit_channel(b), unit_channel(a)))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// One color component: its number, and whether it was a percentage.
#[derive(Clone, Copy)]
struct Component {
    value: f32,
    percent: bool,
}

impl Component {
    /// The component on its own scale, where 100% is `full`.
    fn unit(self, full: f32) -> f32 {
        if self.percent { self.value / 100.0 * full } else { self.value }
    }
}

/// The three components and the alpha (0..1) of a modern color function:
/// `f(a b c)`, `f(a b c / alpha)` or the comma form. `none` is zero.
fn components(args: &[Value]) -> Option<([Component; 3], f32)> {
    let mut found = Vec::new();
    let mut alpha = None;
    let mut after_slash = false;
    for arg in args {
        let component = match arg {
            Value::Keyword(k) if k == "," => continue,
            Value::Keyword(k) if k == "/" => {
                after_slash = true;
                continue;
            }
            Value::Keyword(k) if k.eq_ignore_ascii_case("none") => Component { value: 0.0, percent: false },
            Value::Keyword(k) => Component { value: k.trim_end_matches("deg").parse().ok()?, percent: false },
            Value::Length(n, Unit::Percent) => Component { value: *n, percent: true },
            Value::Length(n, _) => Component { value: *n, percent: false },
            _ => return None,
        };
        if after_slash {
            alpha = Some(component.unit(1.0));
        } else {
            found.push(component);
        }
    }
    if found.len() < 3 {
        return None;
    }
    let alpha = match (alpha, found.get(3)) {
        (Some(a), _) => a,
        (None, Some(a)) => a.unit(1.0),
        (None, None) => 1.0,
    };
    Some(([found[0], found[1], found[2]], alpha.clamp(0.0, 1.0)))
}

fn unit_channel(v: f32) -> u8 {
    (v * 255.0).round().clamp(0.0, 255.0) as u8
}

fn to_gamma(v: f32) -> f32 {
    if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.max(0.0).powf(1.0 / 2.4) - 0.055 }
}

fn to_linear(v: f32) -> f32 {
    if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}

/// Oklab to gamma-encoded sRGB, each 0..1 (unclamped).
fn oklab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    let l_ = (l + 0.396_337_78 * a + 0.215_803_76 * b).powi(3);
    let m_ = (l - 0.105_561_346 * a - 0.063_854_17 * b).powi(3);
    let s_ = (l - 0.089_484_18 * a - 1.291_485_5 * b).powi(3);
    [
        to_gamma(4.076_741_7 * l_ - 3.307_711_6 * m_ + 0.230_969_94 * s_),
        to_gamma(-1.268_438 * l_ + 2.609_757_4 * m_ - 0.341_319_38 * s_),
        to_gamma(-0.004_196_086_3 * l_ - 0.703_418_6 * m_ + 1.707_614_7 * s_),
    ]
}

/// Gamma-encoded sRGB (0..1) to Oklab.
fn srgb_to_oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb.map(to_linear);
    let l = (0.412_221_47 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// CIE Lab (D50) to gamma-encoded sRGB, each 0..1 (unclamped).
fn lab_to_srgb(l: f32, a: f32, b: f32) -> [f32; 3] {
    const EPSILON: f32 = 216.0 / 24389.0;
    const KAPPA: f32 = 24389.0 / 27.0;
    let fy = (l + 16.0) / 116.0;
    let fx = fy + a / 500.0;
    let fz = fy - b / 200.0;
    let inverse = |t: f32| if t.powi(3) > EPSILON { t.powi(3) } else { (116.0 * t - 16.0) / KAPPA };
    let y = if l > KAPPA * EPSILON { fy.powi(3) } else { l / KAPPA };
    let (x, z) = (inverse(fx) * 0.964_22, inverse(fz) * 0.825_21);
    [
        to_gamma(3.133_856 * x - 1.616_866_7 * y - 0.490_614_6 * z),
        to_gamma(-0.978_768_4 * x + 1.916_141_5 * y + 0.033_454 * z),
        to_gamma(0.071_945_3 * x - 0.228_991_4 * y + 1.405_242_7 * z),
    ]
}

/// `color-mix(in <space>, <color> [<p>%], <color> [<p>%])`, mixed with
/// premultiplied alpha in Oklab (for the Lab-like spaces) or sRGB.
fn color_mix(args: &[Value], current: Color) -> Option<Color> {
    // The parser keeps no commas here: `in <space> [<hue method>]`, then
    // each color with an optional percentage.
    let mut perceptual = false;
    let mut sides: Vec<(Color, Option<f32>)> = Vec::new();
    for arg in args.iter().flat_map(|a| match a {
        Value::Multiple(values) => values.iter().collect::<Vec<_>>(),
        other => vec![other],
    }) {
        match arg {
            Value::Keyword(k) if matches!(k.to_ascii_lowercase().as_str(), "oklab" | "oklch" | "lab" | "lch") && sides.is_empty() => {
                perceptual = true;
            }
            Value::Keyword(k) if k == "," || (sides.is_empty() && color(arg, current).is_none()) => {}
            Value::Length(n, Unit::Percent) => {
                if let Some(side) = sides.last_mut() {
                    side.1 = Some(n / 100.0);
                }
            }
            other => sides.push((color(other, current)?, None)),
        }
    }
    let [(c1, p1), (c2, p2)] = sides.as_slice() else {
        return None;
    };
    let (c1, p1, c2, p2) = (*c1, *p1, *c2, *p2);
    let (w1, w2) = match (p1, p2) {
        (None, None) => (0.5, 0.5),
        (Some(a), None) => (a, 1.0 - a),
        (None, Some(b)) => (1.0 - b, b),
        (Some(a), Some(b)) if a + b > 0.0 => (a / (a + b), b / (a + b)),
        _ => return None,
    };
    let scale = match (p1, p2) {
        (Some(a), Some(b)) if a + b < 1.0 => a + b,
        _ => 1.0,
    };
    let rgb = |c: Color| [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0];
    let (a1, a2) = (c1.a as f32 / 255.0, c2.a as f32 / 255.0);
    let (v1, v2) = if perceptual { (srgb_to_oklab(rgb(c1)), srgb_to_oklab(rgb(c2))) } else { (rgb(c1), rgb(c2)) };
    let alpha = a1 * w1 + a2 * w2;
    let mixed = if alpha > 0.0 { [0, 1, 2].map(|i| (v1[i] * a1 * w1 + v2[i] * a2 * w2) / alpha) } else { [0.0; 3] };
    let [r, g, b] = if perceptual { oklab_to_srgb(mixed[0], mixed[1], mixed[2]) } else { mixed };
    Some(Color::new(unit_channel(r), unit_channel(g), unit_channel(b), unit_channel(alpha * scale)))
}

fn named(name: &str) -> Option<Color> {
    let hex = match name {
        "orange" => "#ffa500",
        "pink" => "#ffc0cb",
        "brown" => "#a52a2a",
        "gold" => "#ffd700",
        "indigo" => "#4b0082",
        "violet" => "#ee82ee",
        "darkgray" | "darkgrey" => "#a9a9a9",
        "lightgray" | "lightgrey" => "#d3d3d3",
        "dimgray" | "dimgrey" => "#696969",
        "gainsboro" => "#dcdcdc",
        "whitesmoke" => "#f5f5f5",
        "darkblue" => "#00008b",
        "darkred" => "#8b0000",
        "darkgreen" => "#006400",
        "lightblue" => "#add8e6",
        "skyblue" => "#87ceeb",
        "steelblue" => "#4682b4",
        "royalblue" => "#4169e1",
        "dodgerblue" => "#1e90ff",
        "tomato" => "#ff6347",
        "crimson" => "#dc143c",
        "coral" => "#ff7f50",
        "salmon" => "#fa8072",
        "beige" => "#f5f5dc",
        "ivory" => "#fffff0",
        "khaki" => "#f0e68c",
        "lavender" => "#e6e6fa",
        "linen" => "#faf0e6",
        "slategray" | "slategrey" => "#708090",
        "darkslategray" | "darkslategrey" => "#2f4f4f",
        "lightyellow" => "#ffffe0",
        "lightgreen" => "#90ee90",
        "seagreen" => "#2e8b57",
        "forestgreen" => "#228b22",
        "chocolate" => "#d2691e",
        "tan" => "#d2b48c",
        "orchid" => "#da70d6",
        "plum" => "#dda0dd",
        "turquoise" => "#40e0d0",
        "darkorange" => "#ff8c00",
        "midnightblue" => "#191970",
        "cornflowerblue" => "#6495ed",
        "aliceblue" => "#f0f8ff",
        "ghostwhite" => "#f8f8ff",
        "snow" => "#fffafa",
        "mintcream" => "#f5fffa",
        "honeydew" => "#f0fff0",
        "azure" => "#f0ffff",
        "lightcyan" => "#e0ffff",
        "mistyrose" => "#ffe4e1",
        "wheat" => "#f5deb3",
        "rebeccapurple" => "#663399",
        _ => return None,
    };
    crate::css::Color::from_hex(hex).map(|c| Color::new(c.r, c.g, c.b, c.a))
}

/// Defaults the user agent's style sheet gives each element.
fn user_agent(tag: &str, node: &Node, style: &mut Style, parent: &Style) {
    let font = style.font_size;
    let em = |n: f32| Len::px(n * font);
    style.display = match tag {
        "html" | "body" | "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol" | "dl" | "dt" | "dd"
        | "form" | "header" | "footer" | "main" | "nav" | "section" | "article" | "aside" | "figure"
        | "figcaption" | "blockquote" | "pre" | "hr" | "address" | "fieldset" | "legend" | "details"
        | "summary" | "center" | "caption" | "search" | "menu" | "hgroup" | "#document" | "picture-block" => Display::Block,
        "li" => Display::ListItem,
        "table" => Display::Table,
        "tr" => Display::TableRow,
        "td" | "th" => Display::TableCell,
        "thead" | "tbody" | "tfoot" => Display::TableGroup,
        "img" | "input" | "button" | "select" | "textarea" | "video" | "canvas" | "svg" | "iframe"
        | "progress" | "meter" | "embed" | "object" | "audio" => Display::InlineBlock,
        "head" | "script" | "style" | "meta" | "link" | "title" | "template" | "noscript" | "base" | "rp"
        | "datalist" | "param" | "source" | "track" | "option" | "optgroup" | "area" | "map" => Display::None,
        "col" | "colgroup" => Display::None,
        "dialog" if node.get_attribute("open").is_none() => Display::None,
        "dialog" => Display::Block,
        "slot" => Display::Contents,
        _ => Display::Inline,
    };
    if tag == "input" && node.get_attribute("type").is_some_and(|t| t.eq_ignore_ascii_case("hidden")) {
        style.display = Display::None;
    }
    if node.get_attribute("popover").is_some() {
        if node.get_attribute("data-celeris-popover").is_none() {
            if !(tag == "dialog" && node.get_attribute("open").is_some()) {
                style.display = Display::None;
            }
        } else {
            style.display = Display::Block;
            style.position = Position::Fixed;
            style.inset = [Len::ZERO; 4];
            style.margin = [Len::Auto; 4];
            style.padding = [em(0.25); 4];
            style.border = [2.0; 4];
            style.border_color = [Color::new(0, 0, 0, 255); 4];
            style.background = Some(Color::new(255, 255, 255, 255));
            style.color = Color::new(0, 0, 0, 255);
            style.content_widths[0] = Some(ContentSize::Fit);
            style.content_height = true;
            style.z_index = Some(i32::MAX);
        }
    }
    if tag == "video" {
        style.fit = Fit::Contain;
    }
    if tag == "audio" && node.get_attribute("controls").is_none() {
        style.display = Display::None;
    }
    let vertical = |style: &mut Style, top: f32| {
        style.margin[0] = em(top);
        style.margin[2] = em(top);
    };
    match tag {
        "body" => style.margin = [Len::px(8.0); 4],
        "p" | "dl" | "pre" | "menu" => vertical(style, 1.0),
        "blockquote" | "figure" => {
            vertical(style, 1.0);
            style.margin[1] = Len::px(40.0);
            style.margin[3] = Len::px(40.0);
        }
        "ul" | "ol" => {
            vertical(style, 1.0);
            style.padding[3] = Len::px(40.0);
            if tag == "ol" {
                style.list_style = ListStyle::Decimal;
            } else if !matches!(parent.display, Display::ListItem) {
                style.list_style = ListStyle::Disc;
            } else {
                style.list_style = ListStyle::Circle;
            }
        }
        "caption" => {
            style.align = Align::Center;
            style.caption = true;
        }
        "fieldset" => {
            style.margin = [Len::ZERO, Len::px(2.0), Len::ZERO, Len::px(2.0)];
            style.padding = [em(0.35), em(0.75), em(0.625), em(0.75)];
            style.border = [2.0; 4];
            style.border_color = [Color::new(192, 192, 192, 255); 4];
        }
        "dialog" => {
            let modal = node.get_attribute("data-celeris-modal").is_some();
            style.position = if modal { Position::Fixed } else { Position::Absolute };
            style.inset = if modal { [Len::ZERO; 4] } else { [Len::Auto, Len::ZERO, Len::Auto, Len::ZERO] };
            style.margin = [Len::Auto; 4];
            style.padding = [em(1.0); 4];
            style.border = [2.0; 4];
            style.border_color = [Color::new(0, 0, 0, 255); 4];
            style.background = Some(Color::new(255, 255, 255, 255));
            style.color = Color::new(0, 0, 0, 255);
            style.content_widths[0] = Some(ContentSize::Fit);
            style.content_height = true;
            if modal {
                style.z_index = Some(i32::MAX);
            }
        }
        "legend" => style.padding = [Len::ZERO, Len::px(2.0), Len::ZERO, Len::px(2.0)],
        "dd" => style.margin[3] = Len::px(40.0),
        "details" => style.details_open = node.get_attribute("open").is_some(),
        "summary" => {
            style.display = Display::ListItem;
            style.list_inside = true;
            style.list_style = if parent.details_open { ListStyle::Open } else { ListStyle::Closed };
        }
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let (size, margin) = match tag {
                "h1" => (2.0, 0.67),
                "h2" => (1.5, 0.83),
                "h3" => (1.17, 1.0),
                "h4" => (1.0, 1.33),
                "h5" => (0.83, 1.67),
                _ => (0.67, 2.33),
            };
            style.font_size = parent.font_size * size;
            style.weight = 700;
            let m = Len::px(style.font_size * margin);
            style.margin[0] = m;
            style.margin[2] = m;
        }
        "hr" => {
            style.margin = [Len::px(8.0), Len::Auto, Len::px(8.0), Len::Auto];
            style.border = [1.0; 4];
            style.border_color = [Color::new(204, 204, 204, 255); 4];
        }
        _ => {}
    }
    match tag {
        "b" | "strong" | "th" => style.weight = 700,
        "i" | "em" | "cite" | "var" | "dfn" | "address" => style.italic = true,
        "u" | "ins" => style.underline = true,
        "abbr" | "acronym" if node.get_attribute("title").is_some() => {
            style.underline = true;
            style.line_dots = LineDots::Dotted;
        }
        "s" | "del" | "strike" => style.strike = true,
        "small" => style.font_size = parent.font_size * 0.83,
        "big" => style.font_size = parent.font_size * 1.2,
        "sub" | "sup" => {
            style.font_size = parent.font_size * 0.83;
            style.rise += if tag == "sup" { parent.font_size / 3.0 + 1.0 } else { -(parent.font_size / 5.0 + 1.0) };
        }
        "mark" => {
            style.background = Some(Color::new(255, 255, 0, 255));
            style.color = Color::new(0, 0, 0, 255);
        }
        "center" => style.align = Align::Center,
        "a" if node.get_attribute("href").is_some() => {
            style.color = Color::new(0, 0, 238, 255);
            style.underline = true;
        }
        _ => {}
    }
    if matches!(tag, "code" | "kbd" | "samp" | "tt" | "pre") {
        style.families = ["monospace".into()].into();
        if (parent.font_size - ROOT_FONT).abs() < 0.01 {
            style.font_size = 13.0;
        }
    }
    if tag == "pre" {
        (style.pre, style.line_breaks, style.nowrap) = (true, true, true);
    }
    if tag == "th" {
        style.align = Align::Center;
    }
    if matches!(tag, "td" | "th") {
        style.padding = [Len::px(1.0); 4];
        style.vertical_middle = true;
    }
    if matches!(tag, "input" | "button" | "select" | "textarea") {
        style.font_size = 13.33;
        style.families = ["sans-serif".into()].into();
        style.weight = 400;
        style.italic = false;
        style.line_height = LineHeight::Normal;
        let kind = node.get_attribute("type").unwrap_or("").to_ascii_lowercase();
        let control_border = Color::new(118, 118, 118, 255);
        style.border = [1.0; 4];
        style.border_color = [control_border; 4];
        style.radii = [Len::px(2.0); 4];
        let is_button = tag == "button" || matches!(kind.as_str(), "submit" | "button" | "reset" | "image") || tag == "select";
        if is_button {
            style.padding = [Len::px(1.0), Len::px(6.0), Len::px(1.0), Len::px(6.0)];
            style.background = Some(if tag == "select" { Color::new(255, 255, 255, 255) } else { Color::new(239, 239, 239, 255) });
            style.align = Align::Center;
        } else if matches!(kind.as_str(), "checkbox" | "radio") {
            style.border = [1.0; 4];
            style.margin = [Len::px(3.0), Len::px(3.0), Len::px(3.0), Len::px(4.0)];
            style.background = Some(Color::new(255, 255, 255, 255));
            style.radii = [Len::px(if kind == "radio" { 6.5 } else { 2.0 }); 4];
        } else {
            style.padding = [Len::px(1.0), Len::px(2.0), Len::px(1.0), Len::px(2.0)];
            style.background = Some(Color::new(255, 255, 255, 255));
            style.color = Color::new(0, 0, 0, 255);
        }
        match kind.as_str() {
            _ if tag == "textarea" => style.families = ["monospace".into()].into(),
            "range" if tag == "input" => {
                style.border = [0.0; 4];
                style.background = None;
                style.padding = [Len::ZERO; 4];
                style.margin = [Len::px(2.0); 4];
            }
            _ => {}
        }
    }
}

/// What old HTML attributes mean for style; author CSS overrides them.
fn presentational_hints(tag: &str, node: &Node, style: &mut Style, parent: &Style, viewport: Viewport) {
    if super::vector::takes_paint(tag) {
        svg_hints(node, style, parent, viewport);
    }
    let attr = |name: &str| node.get_attribute(name).map(str::trim).filter(|v| !v.is_empty());
    let dimension = |value: &str| -> Option<Len> {
        if let Some(p) = value.strip_suffix('%') {
            return p.trim().parse().ok().map(|pct| Len::Fixed { px: 0.0, pct });
        }
        value.trim_end_matches("px").parse().ok().map(Len::px)
    };
    if matches!(tag, "table" | "td" | "th" | "col" | "colgroup" | "hr" | "div" | "iframe" | "object" | "embed" | "video" | "img" | "svg") {
        if let Some(w) = attr("width").and_then(dimension) {
            style.width = w;
        }
        if let Some(h) = attr("height").and_then(dimension) {
            style.height = h;
        }
    }
    if let Some(color) = attr("bgcolor").and_then(|c| html_color(c)) {
        style.background = Some(color);
    }
    if tag == "table" && quirks() {
        // An old page's table does not take these from around it.
        style.align = Align::Start;
        style.center_blocks = false;
        style.font_size = ROOT_FONT;
        style.weight = 400;
        style.italic = false;
        style.line_height = LineHeight::Normal;
        (style.pre, style.line_breaks, style.nowrap) = (false, false, false);
    }
    match attr("align").map(|a| a.to_ascii_lowercase()).as_deref() {
        Some("center") | Some("middle") if tag != "img" => {
            style.align = Align::Center;
            style.center_blocks = true;
            if tag == "table" {
                style.margin[1] = Len::Auto;
                style.margin[3] = Len::Auto;
            }
        }
        Some("right") if tag != "img" => style.align = Align::End,
        Some("left") if tag != "img" => style.align = Align::Start,
        Some("left") | Some("right") if tag == "img" => {
            style.float = true;
            style.float_right = attr("align").is_some_and(|a| a.eq_ignore_ascii_case("right"));
        }
        _ => {}
    }
    if tag == "center" {
        style.align = Align::Center;
        style.center_blocks = true;
        style.display = Display::Block;
    }
    if attr("valign").is_some_and(|v| v.eq_ignore_ascii_case("middle") || v.eq_ignore_ascii_case("center")) {
        style.vertical_middle = true;
    } else if attr("valign").is_some() {
        style.vertical_middle = false;
    }
    if matches!(tag, "td" | "th") && node.get_attribute("nowrap").is_some() {
        style.nowrap = true;
    }
    if tag == "table" {
        style.border_box = true;
        style.cell_spacing = attr("cellspacing").and_then(|v| v.parse().ok());
        style.cell_padding = attr("cellpadding").and_then(|v| v.parse().ok());
        if let Some(b) = attr("border").and_then(|v| v.parse::<f32>().ok()).filter(|b| *b > 0.0) {
            style.border = [b; 4];
            style.border_color = [Color::new(128, 128, 128, 255); 4];
        }
    }
    if matches!(tag, "td" | "th") {
        if let Some(p) = parent.cell_padding {
            style.padding = [Len::px(p); 4];
        }
    }
    if matches!(tag, "tr" | "tbody" | "thead" | "tfoot") {
        style.cell_padding = parent.cell_padding;
    }
    if tag == "font" {
        if let Some(color) = attr("color").and_then(|c| html_color(c)) {
            style.color = color;
        }
        if let Some(face) = attr("face") {
            style.families = face.split(',').map(|f| f.trim().to_string()).collect();
        }
        if let Some(size) = attr("size") {
            let base = 3i32;
            let n = if let Some(rel) = size.strip_prefix('+') {
                base + rel.parse::<i32>().unwrap_or(0)
            } else if let Some(rel) = size.strip_prefix('-') {
                base - rel.parse::<i32>().unwrap_or(0)
            } else {
                size.parse().unwrap_or(base)
            };
            style.font_size = [10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0][(n.clamp(1, 7) - 1) as usize];
        }
    }
    if tag == "body" {
        if let Some(color) = attr("text").and_then(|c| html_color(c)) {
            style.color = color;
        }
        for (name, i) in [("topmargin", 0), ("rightmargin", 1), ("bottommargin", 2), ("leftmargin", 3), ("marginheight", 0), ("marginwidth", 3)] {
            if let Some(px) = attr(name).and_then(|v| v.parse::<f32>().ok()) {
                style.margin[i] = Len::px(px);
                if name == "marginheight" {
                    style.margin[2] = Len::px(px);
                } else if name == "marginwidth" {
                    style.margin[1] = Len::px(px);
                }
            }
        }
    }
    let _ = viewport;
}

/// An HTML colour attribute: a name or hex, with or without `#`.
fn html_color(value: &str) -> Option<Color> {
    let value = value.trim();
    if let Some(c) = color(&Value::Keyword(value.to_string()), Color::new(0, 0, 0, 255)) {
        return Some(c);
    }
    let hex = value.trim_start_matches('#');
    crate::css::Color::from_hex(&format!("#{hex}")).map(|c| Color::new(c.r, c.g, c.b, c.a))
}

fn edges4<T: Copy>(values: &[T]) -> Option<[T; 4]> {
    Some(match values {
        [a] => [*a, *a, *a, *a],
        [a, b] => [*a, *b, *a, *b],
        [a, b, c] => [*a, *b, *c, *b],
        [a, b, c, d, ..] => [*a, *b, *c, *d],
        [] => return None,
    })
}

fn side(name: &str) -> Option<usize> {
    Some(match name {
        "top" => 0,
        "right" => 1,
        "bottom" => 2,
        "left" => 3,
        "block-start" => 0,
        "inline-end" => 1,
        "block-end" => 2,
        "inline-start" => 3,
        _ => return None,
    })
}

fn border_width(value: &Value, font: f32, viewport: Viewport) -> Option<f32> {
    match keyword(value).as_deref() {
        Some("thin") => Some(1.0),
        Some("medium") => Some(3.0),
        Some("thick") => Some(5.0),
        _ => length(value, font, viewport).and_then(|l| l.resolve(0.0)),
    }
}

const BORDER_STYLES: &[&str] = &["none", "hidden", "solid", "dashed", "dotted", "double", "groove", "ridge", "inset", "outset"];

/// `1px solid red` in any order: (width, style is visible, color).
fn border_parts(value: &Value, style: &Style, viewport: Viewport) -> (Option<f32>, Option<bool>, Option<Color>) {
    let (mut width, mut visible, mut col) = (None, None, None);
    for part in parts(value) {
        if let Some(k) = keyword(part)
            && BORDER_STYLES.contains(&k.as_str())
        {
            visible = Some(k != "none" && k != "hidden");
        } else if let Some(w) = border_width(part, style.font_size, viewport) {
            width = Some(w);
        } else if let Some(c) = color(part, style.color) {
            col = Some(c);
        }
    }
    (width, visible, col)
}

fn apply_border(sides: &[usize], value: &Value, style: &mut Style, viewport: Viewport) {
    let (width, visible, col) = border_parts(value, style, viewport);
    for &i in sides {
        let shown = visible.unwrap_or(false);
        style.border[i] = if shown { width.unwrap_or(3.0) } else { 0.0 };
        style.border_color[i] = col.unwrap_or(style.color);
    }
}

fn items(k: &str) -> Option<Items> {
    Some(match k {
        "stretch" | "normal" => Items::Stretch,
        "flex-start" | "start" | "self-start" | "left" => Items::Start,
        "center" => Items::Center,
        "flex-end" | "end" | "self-end" | "right" => Items::End,
        "baseline" | "first baseline" | "last baseline" => Items::Baseline,
        _ => return None,
    })
}

/// Whether an element takes the property from its parent when nothing sets it.
fn is_inherited(property: &str) -> bool {
    matches!(
        property,
        "color" | "font" | "font-size" | "font-family" | "font-weight" | "font-style" | "line-height" | "text-align"
            | "white-space" | "text-transform" | "visibility" | "pointer-events" | "list-style" | "list-style-type"
            | "word-break" | "overflow-wrap" | "word-wrap" | "text-indent" | "letter-spacing" | "list-style-position"
            | "white-space-collapse" | "text-wrap" | "text-wrap-mode" | "border-collapse" | "border-spacing" | "caption-side"
    )
}

/// `initial`, `unset` and `revert` (with `revert-layer`).
#[derive(Clone, Copy, PartialEq)]
enum Reset {
    Initial,
    Unset,
    Revert,
}

fn reset(value: &Value) -> Option<Reset> {
    let Value::Keyword(word) = value else { return None };
    let is = |known: &str| word.eq_ignore_ascii_case(known);
    if is("initial") {
        Some(Reset::Initial)
    } else if is("unset") {
        Some(Reset::Unset)
    } else {
        (is("revert") || is("revert-layer")).then_some(Reset::Revert)
    }
}

/// The bit of `Style::holds` for a property, and whether its value sets it.
fn holds(property: &str, value: &Value) -> Option<(u8, bool)> {
    let text = || value.css_text().to_ascii_lowercase();
    let set = || !matches!(text().as_str(), "" | "none" | "initial" | "unset" | "inherit" | "revert");
    let names = |words: &[&str]| text().split([' ', ',']).any(|word| words.contains(&word));
    Some(match property {
        "transform" => (1, set()),
        "translate" | "rotate" | "scale" => (2, set()),
        "filter" => (4, set()),
        "backdrop-filter" => (8, set()),
        "perspective" => (16, set()),
        "will-change" => (32, names(&["transform", "translate", "rotate", "scale", "filter", "backdrop-filter", "perspective"])),
        "contain" => (64, names(&["paint", "layout", "strict", "content"])),
        _ => return None,
    })
}

/// The sides a logical `inset` or `border` property is about, as their own properties, for text
/// that runs from left to right.
fn physical(property: &str) -> Option<Vec<String>> {
    let (kind, rest) = property.split_once('-').filter(|(kind, _)| matches!(*kind, "inset" | "border"))?;
    let (sides, part): (&[&str], &str) = [
        ("block-start", &["top"][..]),
        ("block-end", &["bottom"]),
        ("inline-start", &["left"]),
        ("inline-end", &["right"]),
        ("block", &["top", "bottom"]),
        ("inline", &["left", "right"]),
    ]
    .into_iter()
    .find_map(|(name, sides)| Some((sides, rest.strip_prefix(name).filter(|part| part.is_empty() || part.starts_with('-'))?)))?;
    Some(sides.iter().map(|side| if kind == "inset" { side.to_string() } else { format!("border-{side}{part}") }).collect())
}

fn apply(property: &str, value: &Value, style: &mut Style, parent: &Style, viewport: Viewport) {
    if let Some(sides) = physical(property) {
        // Two values are the start and the end, but `border-block: 1px solid` is one of three parts.
        let values = parts(value);
        let two = values.len() == 2 && !matches!(property, "border-block" | "border-inline") && sides.len() == 2;
        for (i, side) in sides.iter().enumerate() {
            apply(side, if two { values[i] } else { value }, style, parent, viewport);
        }
        return;
    }
    if let Some((bit, on)) = holds(property, value) {
        style.holds = if on { style.holds | bit } else { style.holds & !bit };
    }
    if matches!(value, Value::None) {
        return;
    }
    let font = style.font_size;
    let len = |v: &Value| length(v, font, viewport);
    let k = keyword(value);
    if k.as_deref() == Some("inherit") {
        take_one(property, style, parent);
        return;
    }
    match property {
        "display" => {
            let words: Vec<String> = parts(value).iter().filter_map(|v| keyword(v)).collect();
            let has = |w: &str| words.iter().any(|x| x == w);
            style.caption = has("table-caption");
            style.display = if has("none") {
                Display::None
            } else if has("contents") {
                Display::Contents
            } else if has("flex") || has("-webkit-flex") || has("-webkit-box") {
                if has("inline") { Display::InlineFlex } else { Display::Flex }
            } else if has("inline-flex") || has("-webkit-inline-flex") || has("-webkit-inline-box") {
                Display::InlineFlex
            } else if has("grid") {
                if has("inline") { Display::InlineGrid } else { Display::Grid }
            } else if has("inline-grid") {
                Display::InlineGrid
            } else if has("inline-block") || has("inline-table") || (has("inline") && has("flow-root")) {
                Display::InlineBlock
            } else if has("list-item") {
                Display::ListItem
            } else if has("table") {
                Display::Table
            } else if has("table-row") {
                Display::TableRow
            } else if has("table-cell") {
                Display::TableCell
            } else if has("table-row-group") || has("table-header-group") || has("table-footer-group") {
                Display::TableGroup
            } else if has("inline") || has("ruby") {
                Display::Inline
            } else if has("block") || has("flow-root") || has("table-caption") {
                Display::Block
            } else {
                style.display
            };
        }
        "position" => {
            style.position = match k.as_deref() {
                Some("relative") => Position::Relative,
                Some("absolute") => Position::Absolute,
                Some("fixed") => Position::Fixed,
                Some("sticky") | Some("-webkit-sticky") => Position::Sticky,
                _ => Position::Static,
            }
        }
        "top" | "right" | "bottom" | "left" => {
            if let (Some(i), Some(l)) = (side(property), len(value)) {
                style.inset[i] = l;
            }
        }
        "inset" => {
            let values: Vec<Len> = parts(value).iter().filter_map(|v| len(v)).collect();
            if let Some(e) = edges4(&values) {
                style.inset = e;
            }
        }
        "float" => {
            style.float = matches!(k.as_deref(), Some("left") | Some("right") | Some("inline-start") | Some("inline-end"));
            style.float_right = matches!(k.as_deref(), Some("right") | Some("inline-end"));
        }
        "clear" => {
            style.clear = match k.as_deref() {
                Some("left") | Some("inline-start") => 1,
                Some("right") | Some("inline-end") => 2,
                Some("both") => 3,
                _ => 0,
            }
        }
        "visibility" => style.visible = !matches!(k.as_deref(), Some("hidden") | Some("collapse")),
        "z-index" => style.z_index = if k.as_deref() == Some("auto") { None } else { number(value).map(|n| n.round() as i32) },
        "pointer-events" => style.no_pointer = k.as_deref() == Some("none"),
        "transform" => {
            style.translate = transform_translation(value, font, viewport);
            style.transform_ops = transform_ops(value, font, viewport);
        }
        _ if matches!(property.strip_prefix("-webkit-").unwrap_or(property).split('-').next(), Some("animation" | "transition")) => {
            apply_motion(property.strip_prefix("-webkit-").unwrap_or(property), value, style);
        }
        "transform-origin" => {
            style.transform_origin = transform_origin(value, font, viewport);
            style.set_paint(property, String::new());
        }
        _ if is_paint(property) => {
            if let Some(text) = paint_text(property, value, font, viewport) {
                style.set_paint(property, text);
            }
        }
        "translate" => {
            let parts: Vec<&Value> = match value {
                Value::Multiple(parts) => parts.iter().collect(),
                other => vec![other],
            };
            let at = |i: usize| parts.get(i).and_then(|v| length(v, font, viewport)).unwrap_or(Len::ZERO);
            style.translate = if matches!(value, Value::Keyword(k) if k.eq_ignore_ascii_case("none")) { [Len::ZERO; 2] } else { [at(0), at(1)] };
        }
        "opacity" => {
            if let Some(n) = number(value) {
                style.opacity = n.clamp(0.0, 1.0);
            }
        }
        "width" | "height" | "min-width" | "max-width" | "min-height" | "max-height" | "inline-size" | "block-size" => {
            let parsed = match k.as_deref() {
                Some("none") if property.starts_with("max") => Some(Len::Auto),
                Some("fit-content" | "max-content" | "min-content" | "-webkit-fit-content" | "-webkit-max-content" | "-webkit-min-content") => Some(Len::Auto),
                _ => len(value),
            };
            if let Some(l) = parsed {
                let slot = match property {
                    "width" | "inline-size" => Some(0),
                    "min-width" => Some(1),
                    "max-width" => Some(2),
                    _ => None,
                };
                if let Some(slot) = slot {
                    style.content_widths[slot] = match k.as_deref().map(|k| k.trim_start_matches("-webkit-")) {
                        Some("fit-content") => Some(ContentSize::Fit),
                        Some("max-content") => Some(ContentSize::Max),
                        Some("min-content") => Some(ContentSize::Min),
                        _ => None,
                    };
                }
                match property {
                    "width" | "inline-size" => style.width = l,
                    "height" | "block-size" => {
                        style.height = l;
                        style.content_height = k.as_deref().is_some_and(|k| k.ends_with("-content"));
                    }
                    "min-width" => style.min_width = l,
                    "max-width" => style.max_width = l,
                    "min-height" => style.min_height = l,
                    _ => style.max_height = l,
                }
            }
        }
        "box-sizing" => style.border_box = k.as_deref() == Some("border-box"),
        "margin" | "padding" => {
            let values: Vec<Len> = parts(value).iter().filter_map(|v| len(v)).collect();
            if let Some(e) = edges4(&values) {
                if property == "margin" { style.margin = e } else { style.padding = e }
            }
        }
        "margin-inline" | "margin-block" | "padding-inline" | "padding-block" => {
            let values: Vec<Len> = parts(value).iter().filter_map(|v| len(v)).collect();
            let (a, b) = match values.as_slice() {
                [a] => (*a, *a),
                [a, b, ..] => (*a, *b),
                _ => return,
            };
            let target = if property.starts_with("margin") { &mut style.margin } else { &mut style.padding };
            if property.ends_with("inline") {
                target[3] = a;
                target[1] = b;
            } else {
                target[0] = a;
                target[2] = b;
            }
        }
        p if p.starts_with("margin-") || p.starts_with("padding-") => {
            let (kind, rest) = p.split_once('-').unwrap_or((p, ""));
            if let (Some(i), Some(l)) = (side(rest), len(value)) {
                if kind == "margin" { style.margin[i] = l } else { style.padding[i] = l }
            }
        }
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let sides: Vec<usize> = match property.strip_prefix("border-").and_then(side) {
                Some(i) => vec![i],
                None => vec![0, 1, 2, 3],
            };
            apply_border(&sides, value, style, viewport);
        }
        "border-width" => {
            let values: Vec<f32> = parts(value).iter().filter_map(|v| border_width(v, font, viewport)).collect();
            if let Some(e) = edges4(&values) {
                for i in 0..4 {
                    if style.border[i] > 0.0 || e[i] > 0.0 {
                        style.border[i] = e[i];
                    }
                }
            }
        }
        "border-style" => {
            let values: Vec<bool> = parts(value).iter().filter_map(|v| keyword(v)).map(|k| k != "none" && k != "hidden").collect();
            if let Some(e) = edges4(&values) {
                for i in 0..4 {
                    if !e[i] {
                        style.border[i] = 0.0;
                    } else if style.border[i] == 0.0 {
                        style.border[i] = 3.0;
                    }
                }
            }
        }
        "border-color" => {
            let values: Vec<Color> = parts(value).iter().filter_map(|v| color(v, style.color)).collect();
            if let Some(e) = edges4(&values) {
                style.border_color = e;
            }
        }
        p if p.starts_with("border-") && (p.ends_with("-width") || p.ends_with("-color") || p.ends_with("-style")) => {
            let middle = &p["border-".len()..p.rfind('-').unwrap_or(p.len())];
            let Some(i) = side(middle) else { return };
            if p.ends_with("-width") {
                if let Some(w) = border_width(value, font, viewport) {
                    style.border[i] = w;
                }
            } else if p.ends_with("-color") {
                if let Some(c) = color(value, style.color) {
                    style.border_color[i] = c;
                }
            } else if matches!(k.as_deref(), Some("none") | Some("hidden")) {
                style.border[i] = 0.0;
            } else if style.border[i] == 0.0 {
                style.border[i] = 3.0;
            }
        }
        "border-radius" | "-webkit-border-radius" => {
            // Only the horizontal radii of an elliptical `a / b` are used.
            let values: Vec<Len> = parts(value).iter().take_while(|v| keyword(v).as_deref() != Some("/")).filter_map(|v| len(v)).collect();
            if let Some(r) = edges4(&values) {
                style.radii = r;
            }
        }
        "border-top-left-radius" | "border-start-start-radius" | "border-top-right-radius" | "border-start-end-radius" | "border-bottom-right-radius"
        | "border-end-end-radius" | "border-bottom-left-radius" | "border-end-start-radius" => {
            let corner = match property {
                "border-top-left-radius" | "border-start-start-radius" => 0,
                "border-top-right-radius" | "border-start-end-radius" => 1,
                "border-bottom-right-radius" | "border-end-end-radius" => 2,
                _ => 3,
            };
            if let Some(r) = parts(value).first().and_then(|v| len(v)) {
                style.radii[corner] = r;
            }
        }
        "box-shadow" | "-webkit-box-shadow" => style.shadows = box_shadows(value, style.color, font, viewport),
        "object-fit" => {
            style.fit = match k.as_deref() {
                Some("contain") => Fit::Contain,
                Some("cover") => Fit::Cover,
                Some("none") => Fit::None,
                Some("scale-down") => Fit::ScaleDown,
                _ => Fit::Fill,
            }
        }
        "object-position" => {
            if let Some(p) = position(&parts(value), font, viewport) {
                style.fit_position = p;
            }
        }
        "aspect-ratio" => {
            let numbers: Vec<f32> = parts(value).iter().filter_map(|v| number(v)).collect();
            style.aspect_ratio = match numbers.as_slice() {
                [w] if *w > 0.0 => Some(*w),
                [w, h, ..] if *w > 0.0 && *h > 0.0 => Some(w / h),
                _ => None,
            };
        }
        "background-clip" | "-webkit-background-clip" => style.clip_text = parts(value).iter().any(|v| keyword(v).as_deref() == Some("text")),
        "-webkit-text-fill-color" => {
            if let Some(c) = color(value, style.color) {
                style.color = c;
            }
        }
        "background-size" | "-webkit-background-size" | "background-position" | "background-repeat" | "background-position-x" | "background-position-y" => {
            let mut layers = style.layers.as_deref().cloned().unwrap_or_default();
            let groups = comma_groups(value);
            match property {
                "background-repeat" => layers.repeats = groups.iter().filter_map(|g| background_repeat(g)).collect(),
                "background-position" => layers.positions = groups.iter().filter_map(|g| position(g, font, viewport)).collect(),
                "background-position-x" | "background-position-y" => {
                    let axis = usize::from(property.ends_with('y'));
                    let values: Vec<Len> = groups.iter().filter_map(|g| position(g, font, viewport).map(|p| if matches!(g.as_slice(), [v] if matches!(keyword(v).as_deref(), Some("top" | "bottom"))) { p[1] } else { p[0] })).collect();
                    let count = layers.positions.len().max(values.len());
                    if !values.is_empty() {
                        let old = std::mem::take(&mut layers.positions);
                        for i in 0..count {
                            let mut p = if old.is_empty() { [Len::ZERO; 2] } else { old[i % old.len()] };
                            p[axis] = values[i % values.len()];
                            layers.positions.push(p);
                        }
                    }
                }
                _ => layers.sizes = groups.iter().filter_map(|g| background_size(g, font, viewport)).collect(),
            }
            style.layers = Some(Rc::new(layers));
        }
        "background" | "background-color" => {
            let mut found = None;
            for part in parts(value) {
                if let Some(c) = color(part, style.color) {
                    found = Some(c);
                }
                if property == "background"
                    && let Value::Function(name, args) = part
                    && name.eq_ignore_ascii_case("url")
                    && let Some(Value::String(url)) = args.first()
                {
                    style.background_image = Some(url.clone());
                }
            }
            if property == "background" {
                style.background = found.filter(|c| c.a > 0);
                style.layers = background_layers(value, style.color, font, viewport).map(Rc::new);
                if k.as_deref() == Some("none") {
                    style.background_image = None;
                }
            } else if let Some(c) = found {
                style.background = (c.a > 0).then_some(c);
            }
        }
        "mask" | "-webkit-mask" => {
            let layers = background_layers(value, style.color, font, viewport).unwrap_or_default();
            style.mask_image = layers.pictures.first().and_then(|p| if let Picture::Url(url) = p { Some(url.clone()) } else { None });
            style.mask_size = layers.sizes.first().copied().unwrap_or(Size::AUTO);
            style.mask_position = layers.positions.first().copied().unwrap_or([Len::ZERO; 2]);
        }
        "mask-size" | "-webkit-mask-size" => {
            if let Some(size) = background_size(&parts(value), font, viewport) {
                style.mask_size = size;
            }
        }
        "mask-position" | "-webkit-mask-position" => {
            if let Some(p) = position(&parts(value), font, viewport) {
                style.mask_position = p;
            }
        }
        "mask-image" | "-webkit-mask-image" => {
            style.mask_image = match value {
                Value::Function(name, args) if name.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Value::String(url)) => Some(url.clone()),
                    _ => None,
                },
                _ => None,
            }
        }
        "background-image" => {
            let pictures: Vec<Picture> = comma_groups(value).iter().filter_map(|g| g.first().and_then(|v| picture(v, style.color, font, viewport))).collect();
            let mut layers = style.layers.as_deref().cloned().unwrap_or_default();
            layers.pictures = pictures;
            style.layers = Some(Rc::new(layers));
            style.background_image = match value {
                Value::Function(name, args) if name.eq_ignore_ascii_case("url") => match args.first() {
                    Some(Value::String(url)) => Some(url.clone()),
                    _ => None,
                },
                _ => None,
            }
        }
        "overflow" | "overflow-x" | "overflow-y" => {
            style.overflow_hidden = parts(value).iter().filter_map(|v| keyword(v)).any(|k| k != "visible");
            style.overflow_scroll = parts(value).iter().filter_map(|v| keyword(v)).any(|k| k == "auto" || k == "scroll");
        }
        "color" => {
            if let Some(c) = color(value, parent.color) {
                style.color = c;
            }
        }
        "font-size" => {
            let size = match k.as_deref() {
                Some("xx-small") => Some(9.0),
                Some("x-small") => Some(10.0),
                Some("small") => Some(13.0),
                Some("medium") => Some(16.0),
                Some("large") => Some(18.0),
                Some("x-large") => Some(24.0),
                Some("xx-large") => Some(32.0),
                Some("smaller") => Some(parent.font_size * 0.83),
                Some("larger") => Some(parent.font_size * 1.2),
                _ => length(value, parent.font_size, viewport).and_then(|l| l.resolve(parent.font_size)),
            };
            if let Some(s) = size.filter(|s| *s >= 0.0) {
                style.font_size = s;
            }
        }
        "font-family" => {
            let mut families = Vec::new();
            let mut current = String::new();
            for part in parts(value) {
                match part {
                    Value::Keyword(k) if k == "," => {
                        if !current.is_empty() {
                            families.push(std::mem::take(&mut current));
                        }
                    }
                    Value::Keyword(k) | Value::String(k) => {
                        if !current.is_empty() {
                            current.push(' ');
                        }
                        current.push_str(k);
                    }
                    _ => {}
                }
            }
            if !current.is_empty() {
                families.push(current);
            }
            if !families.is_empty() {
                style.families = families.into();
            }
        }
        "font-weight" => {
            style.weight = match k.as_deref() {
                Some("bold") => 700,
                Some("normal") => 400,
                Some("bolder") => (parent.weight + 300).min(900),
                Some("lighter") => parent.weight.saturating_sub(300).max(100),
                Some(n) => n.parse().unwrap_or(style.weight),
                None => style.weight,
            }
        }
        "font-style" => style.italic = matches!(k.as_deref(), Some("italic") | Some("oblique")),
        "font" => apply_font(value, style, parent, viewport),
        "line-height" => {
            style.line_height = match value {
                Value::Keyword(k) if k.eq_ignore_ascii_case("normal") => LineHeight::Normal,
                Value::Keyword(k) => match k.parse::<f32>() {
                    Ok(n) => LineHeight::Factor(n),
                    Err(_) => style.line_height,
                },
                Value::Length(n, Unit::Percent) => LineHeight::Px(n / 100.0 * style.font_size),
                Value::Length(n, Unit::Em) => LineHeight::Px(n * style.font_size),
                // `calc(16 / 13)` is a plain number, as `1.23` is.
                Value::Function(..) if let Some(n) = number(value) => LineHeight::Factor(n),
                other => match len(other).and_then(|l| l.resolve(style.font_size)) {
                    Some(px) => LineHeight::Px(px),
                    None => style.line_height,
                },
            }
        }
        "text-align" => {
            style.align = match k.as_deref() {
                Some("center") | Some("-webkit-center") => Align::Center,
                Some("right") | Some("end") | Some("-webkit-right") => Align::End,
                Some("justify") => Align::Justify,
                Some("left") | Some("start") | Some("-webkit-left") => Align::Start,
                _ => style.align,
            }
        }
        "word-break" => {
            style.word_break = match k.as_deref() {
                Some("keep-all") => super::linebreak::WordBreak::KeepAll,
                Some("break-all") => super::linebreak::WordBreak::BreakAll,
                _ => super::linebreak::WordBreak::Normal,
            }
        }
        "overflow-wrap" | "word-wrap" => {
            style.overflow_wrap = match k.as_deref() {
                Some("anywhere") => super::linebreak::OverflowWrap::Anywhere,
                Some("break-word") => super::linebreak::OverflowWrap::BreakWord,
                _ => super::linebreak::OverflowWrap::Normal,
            }
        }
        "white-space" => {
            let (pre, line_breaks, nowrap) = match k.as_deref() {
                Some("pre") => (true, true, true),
                Some("pre-wrap" | "break-spaces") => (true, true, false),
                Some("pre-line") => (false, true, false),
                Some("nowrap") => (false, false, true),
                Some("normal") => (false, false, false),
                _ => return,
            };
            (style.pre, style.line_breaks, style.nowrap) = (pre, line_breaks, nowrap);
        }
        "white-space-collapse" => {
            (style.pre, style.line_breaks) = match k.as_deref() {
                Some("preserve" | "break-spaces") => (true, true),
                Some("preserve-breaks") => (false, true),
                Some("collapse") => (false, false),
                _ => return,
            };
        }
        "text-wrap" | "text-wrap-mode" => match k.as_deref() {
            Some("nowrap") => style.nowrap = true,
            Some("wrap" | "balance" | "pretty" | "stable") => style.nowrap = false,
            _ => {}
        },
        "text-decoration" | "text-decoration-line" => {
            let words: Vec<String> = parts(value).iter().filter_map(|v| keyword(v)).collect();
            style.underline = words.iter().any(|w| w == "underline");
            style.strike = words.iter().any(|w| w == "line-through");
            if property == "text-decoration" {
                style.line_color = parts(value).iter().find_map(|v| color(v, style.color));
                style.line_dots = words.iter().find_map(|w| line_dots(w)).unwrap_or(LineDots::Solid);
            }
        }
        "text-decoration-color" => style.line_color = color(value, style.color),
        "text-decoration-style" => {
            if let Some(dots) = k.as_deref().and_then(line_dots) {
                style.line_dots = dots;
            }
        }
        "text-indent" => {
            if let Some(indent) = parts(value).iter().find_map(|v| len(v)).filter(|l| !l.is_auto()) {
                style.text_indent = indent;
            }
        }
        "letter-spacing" => style.tracking = len(value).map_or(0.0, |l| l.or_zero(font)),
        "clip-path" | "-webkit-clip-path" => style.clip_shape = clip_shape(value, font, viewport).map(Rc::new),
        "columns" | "column-count" | "column-width" => {
            for part in parts(value) {
                if let Some(count) = number(part).filter(|n| *n >= 1.0) {
                    style.columns = Some(count as usize);
                } else if let Some(width) = len(part) {
                    style.column_width = width;
                }
            }
        }
        "table-layout" => style.table_fixed = k.as_deref() == Some("fixed"),
        "caption-side" => style.caption_below = matches!(k.as_deref(), Some("bottom" | "block-end")),
        "border-collapse" => style.collapse = k.as_deref() == Some("collapse"),
        "border-spacing" => style.cell_spacing = parts(value).first().and_then(|v| len(v)).map(|l| l.or_zero(0.0)),
        "text-overflow" => style.ellipsis = k.as_deref() == Some("ellipsis"),
        "-webkit-line-clamp" | "line-clamp" => style.line_clamp = number(value).filter(|n| *n >= 1.0).map(|n| n as usize),
        "text-transform" => {
            style.uppercase = match k.as_deref() {
                Some("uppercase") => Some(true),
                Some("lowercase") => Some(false),
                _ => None,
            }
        }
        "list-style" | "list-style-type" | "list-style-position" => {
            for part in parts(value) {
                if let Value::String(text) = part {
                    style.list_text = Some(text.as_str().into());
                    style.list_style = ListStyle::Disc;
                    continue;
                }
                match keyword(part).as_deref() {
                    Some("inside") => style.list_inside = true,
                    Some("outside") => style.list_inside = false,
                    Some(word) => {
                        if let Some(named) = ListStyle::named(word) {
                            style.list_style = named;
                            style.list_text = None;
                        }
                    }
                    None => {}
                }
            }
        }
        "vertical-align" => {
            style.vertical_middle = k.as_deref() == Some("middle");
            style.line_align = match k.as_deref() {
                Some("middle") => LineAlign::Middle,
                Some("top" | "text-top") => LineAlign::Top,
                Some("bottom" | "text-bottom") => LineAlign::Bottom,
                _ => LineAlign::Baseline,
            };
            style.rise = parent.rise + match k.as_deref() {
                Some("super") => parent.font_size / 3.0 + 1.0,
                Some("sub") => -(parent.font_size / 5.0 + 1.0),
                Some(_) => 0.0,
                None => len(value).map_or(0.0, |l| l.or_zero(style.line_px())),
            };
        }
        "flex-direction" | "-webkit-flex-direction" => {
            style.column = matches!(k.as_deref(), Some("column") | Some("column-reverse"));
            style.reverse = k.as_deref().is_some_and(|k| k.ends_with("-reverse"));
        }
        "-webkit-box-orient" => style.column = k.as_deref() == Some("vertical"),
        "flex-wrap" => style.wrap = matches!(k.as_deref(), Some("wrap") | Some("wrap-reverse")),
        "flex-flow" => {
            for word in parts(value).iter().filter_map(|v| keyword(v)) {
                match word.as_str() {
                    "row" | "row-reverse" => {
                        style.column = false;
                        style.reverse = word.ends_with("reverse");
                    }
                    "column" | "column-reverse" => {
                        style.column = true;
                        style.reverse = word.ends_with("reverse");
                    }
                    "wrap" | "wrap-reverse" => style.wrap = true,
                    "nowrap" => style.wrap = false,
                    _ => {}
                }
            }
        }
        "justify-content" | "-webkit-justify-content" | "-webkit-box-pack" | "align-content" | "-webkit-align-content" | "place-content" => {
            let words: Vec<Justify> = parts(value).iter().filter_map(|v| keyword(v)).filter(|word| word != "safe" && word != "unsafe").map(|word| match word.as_str() {
                "center" => Justify::Center,
                "flex-end" | "end" | "right" => Justify::End,
                "space-between" | "justify" => Justify::SpaceBetween,
                "space-around" => Justify::SpaceAround,
                "space-evenly" => Justify::SpaceEvenly,
                "normal" | "stretch" => Justify::Normal,
                _ => Justify::Start,
            }).collect();
            if let (Some(first), Some(last)) = (words.first(), words.last()) {
                if property == "place-content" || property.ends_with("align-content") {
                    style.align_content = *first;
                }
                if !property.ends_with("align-content") {
                    style.justify = *last;
                }
            }
        }
        "align-items" | "-webkit-align-items" | "-webkit-box-align" => {
            if let Some(i) = parts(value).iter().filter_map(|v| keyword(v)).last().and_then(|w| items(&w)) {
                style.align_items = i;
            }
        }
        "align-self" => {
            style.align_self = parts(value).iter().filter_map(|v| keyword(v)).last().and_then(|w| if w == "auto" { None } else { items(&w) });
        }
        "justify-items" | "justify-self" => {
            let word = parts(value).iter().filter_map(|v| keyword(v)).last().and_then(|w| across_items(&w));
            if property == "justify-items" { style.justify_items = word } else { style.justify_self = word }
        }
        "place-items" | "place-self" => {
            let words: Vec<String> = parts(value).iter().filter_map(|v| keyword(v)).filter(|word| word != "safe" && word != "unsafe").collect();
            if let (Some(first), Some(last)) = (words.first(), words.last()) {
                if property == "place-items" {
                    style.align_items = items(first).unwrap_or(style.align_items);
                    style.justify_items = across_items(last);
                } else {
                    style.align_self = if first == "auto" { None } else { items(first) };
                    style.justify_self = across_items(last);
                }
            }
        }
        "gap" | "grid-gap" | "row-gap" | "column-gap" | "grid-row-gap" | "grid-column-gap" => {
            let values: Vec<f32> = parts(value).iter().filter_map(|v| len(v)).map(|l| l.or_zero(0.0)).collect();
            match property {
                "row-gap" | "grid-row-gap" => style.row_gap = values.first().copied().unwrap_or(0.0),
                "column-gap" | "grid-column-gap" => style.column_gap = values.first().copied().unwrap_or(0.0),
                _ => {
                    style.row_gap = values.first().copied().unwrap_or(0.0);
                    style.column_gap = values.get(1).or(values.first()).copied().unwrap_or(0.0);
                }
            }
        }
        "flex" | "-webkit-flex" => {
            let all = parts(value);
            match k.as_deref() {
                Some("none") => {
                    style.grow = 0.0;
                    style.shrink = 0.0;
                    style.basis = Len::Auto;
                }
                Some("auto") => {
                    style.grow = 1.0;
                    style.shrink = 1.0;
                    style.basis = Len::Auto;
                }
                _ => {
                    // The first two unitless numbers are grow and shrink (a
                    // unitless `0` parses as a zero length); the next
                    // non-keyword value is the basis.
                    let flex_number = |v: &Value| match v {
                        Value::Keyword(k) => k.parse::<f32>().ok(),
                        Value::Length(n, Unit::Px) if *n == 0.0 => Some(0.0),
                        _ => None,
                    };
                    let mut numbers: Vec<f32> = Vec::new();
                    let mut basis: Option<Len> = None;
                    for v in &all {
                        if numbers.len() < 2 {
                            if let Some(n) = flex_number(v) {
                                numbers.push(n);
                                continue;
                            }
                        }
                        if matches!(v, Value::Keyword(_)) || basis.is_some() {
                            continue;
                        }
                        basis = len(v);
                    }
                    style.grow = numbers.first().copied().unwrap_or(1.0);
                    style.shrink = numbers.get(1).copied().unwrap_or(1.0);
                    style.basis = basis.unwrap_or(if numbers.is_empty() { Len::Auto } else { Len::ZERO });
                    if all.iter().any(|v| matches!(v, Value::Keyword(k) if k == "auto")) {
                        style.basis = Len::Auto;
                    }
                }
            }
        }
        "flex-grow" | "-webkit-box-flex" => {
            if let Some(n) = number(value) {
                style.grow = n;
            }
        }
        "flex-shrink" => {
            if let Some(n) = number(value) {
                style.shrink = n;
            }
        }
        "flex-basis" => {
            if let Some(l) = len(value) {
                style.basis = l;
            } else if k.as_deref() == Some("content") {
                style.basis = Len::Auto;
            }
        }
        "grid-template-areas" => {
            style.grid_areas = Rc::new(grid_area_rows(value.clone()));
        }
        "grid-template" => {
            let (rows, columns, areas) = grid_template(value, &len);
            style.grid_rows = Rc::new(rows);
            style.grid_columns = Rc::new(columns);
            style.grid_areas = Rc::new(areas);
        }
        "grid-template-columns" | "grid-template-rows" => {
            let tracks = Rc::new(track_list(value, &len));
            if property == "grid-template-columns" {
                style.grid_columns = tracks;
            } else {
                style.grid_rows = tracks;
            }
        }
        "grid-auto-flow" => {
            let has = |word: &str| parts(value).iter().any(|v| keyword(v).as_deref() == Some(word));
            let auto = Rc::make_mut(&mut style.grid_auto);
            (auto.by_column, auto.dense) = (has("column"), has("dense"));
        }
        "grid-auto-columns" | "grid-auto-rows" => {
            let tracks = track_list(value, &len).list;
            let auto = Rc::make_mut(&mut style.grid_auto);
            if property == "grid-auto-columns" { auto.columns = tracks } else { auto.rows = tracks }
        }
        "grid" => {
            let mut sides = split_slashes(value);
            let flow = |side: &[Value]| side.iter().any(|v| keyword(v).as_deref() == Some("auto-flow"));
            let Some(on) = sides.iter().position(|side| flow(side)) else {
                let (rows, columns, areas) = grid_template(value, &len);
                (style.grid_rows, style.grid_columns, style.grid_areas) = (Rc::new(rows), Rc::new(columns), Rc::new(areas));
                style.grid_auto = Rc::new(GridAuto::default());
                return;
            };
            let dense = sides[on].iter().any(|v| keyword(v).as_deref() == Some("dense"));
            sides[on].retain(|v| !matches!(keyword(v).as_deref(), Some("auto-flow" | "dense")));
            let mut lists = sides.into_iter().map(|side| track_list(&Value::Multiple(side), &len));
            let (rows, columns) = (lists.next().unwrap_or_default(), lists.next().unwrap_or_default());
            let mut auto = GridAuto { by_column: on == 1, dense, ..GridAuto::default() };
            (style.grid_rows, style.grid_columns) = if on == 1 {
                auto.columns = columns.list;
                (Rc::new(rows), Rc::default())
            } else {
                auto.rows = rows.list;
                (Rc::default(), Rc::new(columns))
            };
            style.grid_areas = Rc::default();
            style.grid_auto = Rc::new(auto);
        }
        "grid-column" | "grid-row" => {
            let sides = split_slashes(value);
            let start = grid_line(&sides[0]);
            let end = sides.get(1).map_or_else(|| opposite(&start), |side| grid_line(side));
            let placement = GridPlacement { start, end };
            if property == "grid-column" { style.grid_column = placement } else { style.grid_row = placement }
        }
        "grid-column-start" => style.grid_column.start = grid_line(&split_slashes(value)[0]),
        "grid-column-end" => style.grid_column.end = grid_line(&split_slashes(value)[0]),
        "grid-row-start" => style.grid_row.start = grid_line(&split_slashes(value)[0]),
        "grid-row-end" => style.grid_row.end = grid_line(&split_slashes(value)[0]),
        "grid-area" => {
            let sides: Vec<GridLine> = split_slashes(value).iter().map(|side| grid_line(side)).collect();
            let row = sides[0].clone();
            let column = sides.get(1).cloned().unwrap_or_else(|| opposite(&row));
            let row_end = sides.get(2).cloned().unwrap_or_else(|| opposite(&row));
            let column_end = sides.get(3).cloned().unwrap_or_else(|| opposite(&column));
            style.grid_row = GridPlacement { start: row, end: row_end };
            style.grid_column = GridPlacement { start: column, end: column_end };
        }
        "order" => {
            if let Some(n) = number(value) {
                style.order = n as i32;
            }
        }
        _ => {}
    }
}

/// Gives `style` the value `property` has in `from`; false for a property this does not know.
fn take_one(property: &str, style: &mut Style, from: &Style) -> bool {
    if let Some(sides) = physical(property) {
        return sides.iter().fold(false, |known, side| take_one(side, style, from) || known);
    }
    match property {
        "color" => style.color = from.color,
        "font-size" => style.font_size = from.font_size,
        "font-family" => style.families = from.families.clone(),
        "font-weight" => style.weight = from.weight,
        "line-height" => style.line_height = from.line_height,
        "display" => {
            style.display = from.display;
            style.caption = from.caption;
        }
        "background-color" => style.background = from.background,
        "background" => {
            style.background = from.background;
            style.layers = from.layers.clone();
            style.background_image = from.background_image.clone();
        }
        "border-radius" => style.radii = from.radii,
        "width" | "inline-size" => {
            style.width = from.width;
            style.content_widths[0] = from.content_widths[0];
        }
        "height" | "block-size" => {
            style.height = from.height;
            style.content_height = from.content_height;
        }
        "text-decoration" | "text-decoration-line" => {
            style.underline = from.underline;
            style.strike = from.strike;
        }
        "font-style" => style.italic = from.italic,
        "font" => {
            style.italic = from.italic;
            style.weight = from.weight;
            style.font_size = from.font_size;
            style.line_height = from.line_height;
            style.families = from.families.clone();
        }
        "text-align" => {
            style.align = from.align;
            style.center_blocks = from.center_blocks;
        }
        "white-space" | "white-space-collapse" | "text-wrap" | "text-wrap-mode" => {
            style.pre = from.pre;
            style.line_breaks = from.line_breaks;
            style.nowrap = from.nowrap;
        }
        "word-break" => style.word_break = from.word_break,
        "overflow-wrap" | "word-wrap" => style.overflow_wrap = from.overflow_wrap,
        "text-transform" => style.uppercase = from.uppercase,
        "visibility" => style.visible = from.visible,
        "list-style" | "list-style-type" => {
            style.list_style = from.list_style;
            style.list_text = from.list_text.clone();
        }
        "list-style-position" => style.list_inside = from.list_inside,
        "text-indent" => style.text_indent = from.text_indent,
        "letter-spacing" => style.tracking = from.tracking,
        "position" => style.position = from.position,
        "inset" => style.inset = from.inset,
        "float" => { style.float = from.float; style.float_right = from.float_right; }
        "clear" => style.clear = from.clear,
        "z-index" => style.z_index = from.z_index,
        "pointer-events" => style.no_pointer = from.no_pointer,
        "opacity" => style.opacity = from.opacity,
        "transform" => { style.translate = from.translate; style.transform_ops = from.transform_ops.clone(); }
        "translate" => style.translate = from.translate,
        "transform-origin" => style.transform_origin = from.transform_origin,
        "min-width" | "min-inline-size" => style.min_width = from.min_width,
        "max-width" | "max-inline-size" => style.max_width = from.max_width,
        "min-height" | "min-block-size" => style.min_height = from.min_height,
        "max-height" | "max-block-size" => style.max_height = from.max_height,
        "box-sizing" => style.border_box = from.border_box,
        "margin" => style.margin = from.margin,
        "padding" => style.padding = from.padding,
        "border" => { style.border = from.border; style.border_color = from.border_color; }
        "border-width" | "border-style" => style.border = from.border,
        "box-shadow" | "-webkit-box-shadow" => style.shadows = from.shadows.clone(),
        "object-fit" => style.fit = from.fit,
        "object-position" => style.fit_position = from.fit_position,
        "aspect-ratio" => style.aspect_ratio = from.aspect_ratio,
        "background-image" => { style.layers = from.layers.clone(); style.background_image = from.background_image.clone(); }
        "mask" | "-webkit-mask" => { style.mask_image = from.mask_image.clone(); style.mask_size = from.mask_size; style.mask_position = from.mask_position; }
        "mask-image" | "-webkit-mask-image" => style.mask_image = from.mask_image.clone(),
        "overflow" | "overflow-x" | "overflow-y" => { style.overflow_hidden = from.overflow_hidden; style.overflow_scroll = from.overflow_scroll; }
        "clip-path" | "-webkit-clip-path" => style.clip_shape = from.clip_shape.clone(),
        "columns" => { style.columns = from.columns; style.column_width = from.column_width; }
        "column-count" => style.columns = from.columns,
        "column-width" => style.column_width = from.column_width,
        "table-layout" => style.table_fixed = from.table_fixed,
        "caption-side" => style.caption_below = from.caption_below,
        "border-collapse" => style.collapse = from.collapse,
        "border-spacing" => style.cell_spacing = from.cell_spacing,
        "text-overflow" => style.ellipsis = from.ellipsis,
        "-webkit-line-clamp" | "line-clamp" => style.line_clamp = from.line_clamp,
        "vertical-align" => { style.vertical_middle = from.vertical_middle; style.line_align = from.line_align; style.rise = from.rise; }
        "flex-direction" => { style.column = from.column; style.reverse = from.reverse; }
        "flex-wrap" => style.wrap = from.wrap,
        "flex-flow" => { style.column = from.column; style.reverse = from.reverse; style.wrap = from.wrap; }
        "justify-content" => style.justify = from.justify,
        "align-content" => style.align_content = from.align_content,
        "place-content" => { style.justify = from.justify; style.align_content = from.align_content; }
        "align-items" => style.align_items = from.align_items,
        "align-self" => style.align_self = from.align_self,
        "justify-items" => style.justify_items = from.justify_items,
        "justify-self" => style.justify_self = from.justify_self,
        "place-items" => { style.align_items = from.align_items; style.justify_items = from.justify_items; }
        "place-self" => { style.align_self = from.align_self; style.justify_self = from.justify_self; }
        "gap" | "grid-gap" => { style.row_gap = from.row_gap; style.column_gap = from.column_gap; }
        "row-gap" | "grid-row-gap" => style.row_gap = from.row_gap,
        "column-gap" | "grid-column-gap" => style.column_gap = from.column_gap,
        "flex" => { style.grow = from.grow; style.shrink = from.shrink; style.basis = from.basis; }
        "flex-grow" => style.grow = from.grow,
        "flex-shrink" => style.shrink = from.shrink,
        "flex-basis" => style.basis = from.basis,
        "order" => style.order = from.order,
        "grid-template-areas" => style.grid_areas = from.grid_areas.clone(),
        "grid-template" => { style.grid_rows = from.grid_rows.clone(); style.grid_columns = from.grid_columns.clone(); style.grid_areas = from.grid_areas.clone(); }
        "grid-template-columns" => style.grid_columns = from.grid_columns.clone(),
        "grid-template-rows" => style.grid_rows = from.grid_rows.clone(),
        "grid-auto-flow" | "grid-auto-columns" | "grid-auto-rows" => style.grid_auto = from.grid_auto.clone(),
        "grid" => { style.grid_rows = from.grid_rows.clone(); style.grid_columns = from.grid_columns.clone(); style.grid_areas = from.grid_areas.clone(); style.grid_auto = from.grid_auto.clone(); }
        "grid-column" => style.grid_column = from.grid_column.clone(),
        "grid-row" => style.grid_row = from.grid_row.clone(),
        "grid-area" => { style.grid_row = from.grid_row.clone(); style.grid_column = from.grid_column.clone(); }
        "animation" => style.animations = from.animations.clone(),
        "transition" => style.transitions = from.transitions.clone(),
        _ => {
            let sides: &[usize] = match property.trim_start_matches(|c: char| c != '-').trim_start_matches('-') {
                "inline" => &[1, 3],
                "block" => &[0, 2],
                name => match side(name.strip_suffix("-width").or(name.strip_suffix("-style")).unwrap_or(name)) {
                    Some(0) => &[0],
                    Some(1) => &[1],
                    Some(2) => &[2],
                    Some(_) => &[3],
                    None if matches!(property, "top" | "right" | "bottom" | "left") => &[],
                    None => return false,
                },
            };
            if let Some(i) = side(property) {
                style.inset[i] = from.inset[i];
                return true;
            }
            for &i in sides {
                match property.split('-').next() {
                    Some("margin") => style.margin[i] = from.margin[i],
                    Some("padding") => style.padding[i] = from.padding[i],
                    Some("inset") => style.inset[i] = from.inset[i],
                    Some("border") => style.border[i] = from.border[i],
                    _ => return false,
                }
            }
        }
    }
    true
}

/// `italic bold 14px/1.5 Arial, sans-serif`.
fn apply_font(value: &Value, style: &mut Style, parent: &Style, viewport: Viewport) {
    let all = parts(value);
    let Some(size_at) = all.iter().position(|v| {
        matches!(v, Value::Length(..))
            || keyword(v).is_some_and(|k| matches!(k.as_str(), "small" | "medium" | "large" | "x-large" | "xx-large" | "x-small" | "smaller" | "larger"))
    }) else {
        return;
    };
    style.italic = false;
    style.weight = 400;
    for v in &all[..size_at] {
        match keyword(v).as_deref() {
            Some("italic") | Some("oblique") => style.italic = true,
            Some("bold") => style.weight = 700,
            Some("bolder") => style.weight = 700,
            Some("lighter") => style.weight = 300,
            Some(n) if n.parse::<u16>().is_ok() => style.weight = n.parse().unwrap_or(400),
            _ => {}
        }
    }
    apply("font-size", all[size_at], style, parent, viewport);
    let mut rest = size_at + 1;
    style.line_height = LineHeight::Normal;
    if matches!(all.get(rest), Some(Value::Keyword(k)) if k == "/") {
        if let Some(v) = all.get(rest + 1) {
            apply("line-height", v, style, parent, viewport);
        }
        rest += 2;
    }
    if rest < all.len() {
        let family = Value::Multiple(all[rest..].iter().map(|v| (*v).clone()).collect());
        apply("font-family", &family, style, parent, viewport);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Viewport {
        Viewport { width: 1000.0, height: 800.0 }
    }

    /// The style that declarations make on their own.
    fn declared(css: &str) -> Style {
        let mut style = Style::initial();
        let parent = style.clone();
        let sheet = crate::css::parser::CssParser::new(format!("a{{{css}}}")).parse();
        for rule in sheet.style_rules() {
            if let crate::css::rules::Rule::StyleRule { declarations, .. } = rule {
                for d in declarations {
                    apply(&d.property, &d.value, &mut style, &parent, viewport());
                }
            }
        }
        style
    }

    #[test]
    fn logical_sides_are_sides() {
        let style = declared("inset-block:1px 2px;inset-inline:max(0px,calc(4px - .0625rem));inset-inline-end:9px;border-inline:2px solid red;border-block-end:3px solid blue;border-inline-width:4px 5px");
        assert_eq!(style.inset, [Len::px(1.0), Len::px(9.0), Len::px(2.0), Len::px(3.0)]);
        assert_eq!(style.border, [0.0, 5.0, 3.0, 4.0]);
    }

    #[test]
    fn a_line_height_of_a_calculated_number_scales_the_font() {
        let of = |css: &str| declared(&format!("font-size:10px;line-height:{css}")).line_height;
        assert_eq!(of("calc(16 / 8)"), LineHeight::Factor(2.0));
        assert_eq!(of("calc(100% + 4px)"), LineHeight::Px(14.0));
        assert_eq!(of("150%"), LineHeight::Px(15.0));
    }

    #[test]
    fn calc_keeps_a_group_of_numbers_a_number_so_a_length_divided_by_it_is_a_length() {
        // DuckDuckGo sizes result titles with `calc(var(--px-in-rem) * 22)`, where --px-in-rem is
        // `(1rem / (0.9 * 16))`; the group must stay a number for the division to be a length.
        let value = |k: &str| Value::Keyword(k.to_string());
        let rem = Value::Length(1.0, Unit::Rem);
        let group = Value::Function(String::new(), vec![value("0.9"), value("*"), value("16")]);
        let inner = Value::Function(String::new(), vec![rem, value("/"), group]);
        let len = calc_term(&[inner, value("*"), value("22")], 16.0, viewport()).expect("calc resolves").length();
        match len {
            Len::Fixed { px, .. } => assert!((px - 22.0 * 16.0 / 14.4).abs() < 0.01, "{px}"),
            Len::Auto | Len::Limits(_) => panic!("auto"),
        }
    }

    #[test]
    fn initial_unset_revert_and_all_undo_what_was_declared() {
        let style = |css: &str| style_of(css, "<html><body><p id=p><button id=t>x</button></p></body></html>");
        let plain = style("");
        assert!(plain.background.is_some() && plain.border[0] > 0.0);
        let bare = style("p { color: #010203; padding: 9px } button { background-color: initial; border: initial; margin-top: 4px; margin: unset; color: inherit; padding: inherit; width: 5px; width: unset }");
        assert_eq!((bare.background, bare.border, bare.margin, bare.width), (None, [0.0; 4], [Len::ZERO; 4], Len::Auto));
        assert_eq!((bare.color.b, bare.padding[0]), (3, Len::px(9.0)));
        let back = style("button { background-color: red } #t { background-color: revert; border: revert }");
        assert_eq!((back.background, back.border), (plain.background, plain.border));
        let all = style("p { color: #010203 } button { width: 9px; color: red } #t { all: unset; height: 7px }");
        assert_eq!((all.background, all.border, all.width, all.height, all.color.b, all.display), (None, [0.0; 4], Len::Auto, Len::px(7.0), 3, Display::Inline));
        assert_eq!(style("button { all: revert }").background, plain.background);
    }

    fn style_of(css: &str, html: &str) -> Style {
        let dom = crate::html::parser::Parser::new(html.into()).parse();
        let root = dom.root().expect("root").clone();
        let sheet = crate::css::parser::CssParser::new(css.into()).parse();
        let cascade = crate::css::style::StyleEngine::new(sheet).cascade(&root, &crate::css::style::Media { width: 1000.0, height: 800.0, dark: false });
        fn find<'a>(node: &'a Node, id: &str) -> Option<Vec<&'a Node>> {
            if node.get_attribute("id") == Some(id) {
                return Some(vec![node]);
            }
            for child in node.children() {
                if let Some(mut path) = find(child, id) {
                    path.insert(0, node);
                    return Some(path);
                }
            }
            None
        }
        let path = find(&root, "t").expect("target");
        let mut style = Style::initial();
        for node in path {
            let own = cascade.get(&node.id()).cloned().unwrap_or_default();
            style = compute(node, &own, &style, viewport());
        }
        style
    }

    #[test]
    fn variables_that_repeat_each_other_do_not_grow_without_end() {
        let mut css = String::from("* { --v0: 1px 2px 3px 4px; color: red }");
        for level in 1..9 {
            css.push_str(&format!("* {{ --v{level}: {} }}", format!("var(--v{}) ", level - 1).repeat(60)));
        }
        css.push_str("#t { margin: var(--v8); padding-left: var(--v0); width: 7px }");
        let began = std::time::Instant::now();
        let s = style_of(&css, r#"<div><p id="t">x</p></div>"#);
        assert!(began.elapsed().as_secs() < 5, "{:?}", began.elapsed());
        assert_eq!(s.width, Len::px(7.0));
    }

    #[test]
    fn elements_share_variable_tables() {
        let own: Vec<Declaration> = ["--b", "--a", "--c"].map(|name| Declaration::new(name.into(), Value::Keyword(name.into()))).to_vec();
        let custom: Vec<&Declaration> = own.iter().collect();
        let (shared, root) = (SharedVars::default(), Rc::new(Vars::default()));
        let first = shared.of(&own, &custom, &root);
        assert!(Rc::ptr_eq(&first, &shared.of(&own, &custom, &root)));
        assert_eq!(first.get("--a"), Some(&Value::Keyword("--a".into())));
        // Past the depth where tables start over, the nearest value still wins.
        let mut under = first;
        for level in 0..30 {
            let one = [Declaration::new("--a".into(), Value::Keyword(format!("{level}")))];
            under = Vars::declared(&one.iter().collect::<Vec<_>>(), &under, &mut Made::new());
            assert_eq!(under.get("--a"), Some(&Value::Keyword(format!("{level}"))));
            assert_eq!(under.get("--c"), Some(&Value::Keyword("--c".into())));
        }
    }

    #[test]
    fn shorthands_variables_and_relative_sizes_resolve() {
        let s = style_of(
            ":root { --gap: 12px; --brand: #336699 } .box { margin: 4px auto; padding: var(--gap) 2em; border: 2px solid var(--brand); background: rgb(10, 20, 30); font: italic bold 2em/1.5 Georgia, serif; width: calc(50% - 10px) }",
            "<html><body><div class='box' id='t'>x</div></body></html>",
        );
        assert_eq!(s.margin[0], Len::px(4.0));
        assert!(s.margin[1].is_auto());
        assert_eq!(s.font_size, 32.0);
        assert_eq!(s.padding[1], Len::px(64.0), "2em of the element's own 32px");
        assert_eq!(s.padding[0], Len::px(12.0));
        assert_eq!(s.border, [2.0; 4]);
        assert_eq!(s.border_color[0], Color::new(0x33, 0x66, 0x99, 255));
        assert_eq!(s.background, Some(Color::new(10, 20, 30, 255)));
        assert!(s.italic && s.weight == 700);
        assert_eq!(s.line_px(), 48.0);
        assert_eq!(*s.families, ["Georgia", "serif"]);
        assert_eq!(s.width.resolve(200.0), Some(90.0));
    }

    #[test]
    fn clamp_keeps_its_preferred_value_between_the_bounds() {
        let width_of = |value: &str| {
            style_of(
                &format!(".box {{ width: {value} }}"),
                "<html><body><div class='box' id='t'>x</div></body></html>",
            )
            .width
        };
        assert_eq!(width_of("clamp(50px, 20px, 120px)"), Len::px(50.0), "below the minimum");
        assert_eq!(width_of("clamp(50px, 80px, 120px)"), Len::px(80.0), "within the bounds");
        assert_eq!(width_of("clamp(50px, 400px, 120px)"), Len::px(120.0), "above the maximum");
        let vw = width_of("clamp(10px, 50vw, 300px)").resolve(0.0).unwrap();
        assert!((10.0..=300.0).contains(&vw), "a vw preferred value stays within its bounds: {vw}");
    }

    #[test]
    fn modern_color_functions_and_mixing_resolve() {
        let s = style_of(
            ".c { color: oklch(62.8% 0.2577 29.23); background: color-mix(in oklab, #0000ff 50%, transparent); border: 1px solid lab(100 0 0) }",
            "<html><body><div class='c' id='t'>x</div></body></html>",
        );
        let near = |a: Color, b: (u8, u8, u8, u8)| {
            let d = |x: u8, y: u8| (x as i16 - y as i16).abs() <= 2;
            assert!(d(a.r, b.0) && d(a.g, b.1) && d(a.b, b.2) && d(a.a, b.3), "{a:?} vs {b:?}");
        };
        near(s.color, (255, 0, 0, 255));
        near(s.background.expect("mixed background"), (0, 0, 255, 128));
        near(s.border_color[0], (255, 255, 255, 255));
    }

    #[test]
    fn cascade_layers_supports_and_registered_properties_apply() {
        let s = style_of(
            "@layer base, utilities; @property --tw-border-style { syntax: '*'; inherits: false; initial-value: solid }              @layer utilities { .u { color: #00ff00; padding: 3px } } @layer base { #t { color: #ff0000; padding: 9px !important } }              .u { border-width: 2px; border-style: var(--tw-border-style) }              @supports (display: grid) { .u { margin: 5px } } @supports (-webkit-hyphens: none) { .u { margin: 1px } }",
            "<html><body><div class='u' id='t'>x</div></body></html>",
        );
        assert_eq!(s.color, Color::new(0, 255, 0, 255), "a later layer beats a more specific earlier one");
        assert_eq!(s.padding[0], Len::px(9.0), "an earlier layer's !important wins");
        assert_eq!(s.border, [2.0; 4], "the registered property's initial value applies");
        assert_eq!(s.margin[0], Len::px(5.0));
    }

    #[test]
    fn em_sizes_do_not_compound_and_hidden_things_have_no_box() {
        let s = style_of(".a { font-size: 2em }", "<html><body><div class='a'><p id='t'>x</p></div></body></html>");
        assert_eq!(s.font_size, 32.0);
        let hidden = style_of("", "<html><body><input type='hidden' id='t'></body></html>");
        assert_eq!(hidden.display, Display::None);
        let attr = style_of("", "<html><body><p hidden id='t'>x</p></body></html>");
        assert_eq!(attr.display, Display::None);
        let h1 = style_of("", "<html><body><h1 id='t'>x</h1></body></html>");
        assert_eq!((h1.font_size, h1.weight), (32.0, 700));
    }

    #[test]
    fn media_queries_follow_the_viewport() {
        let s = style_of("@media (max-width: 600px) { #t { color: red } } @media (min-width: 900px) { #t { color: blue } }", "<html><body><p id='t'>x</p></body></html>");
        assert_eq!(s.color, Color::new(0, 0, 255, 255));
        let s = style_of("@media(min-width:40rem) { #t { padding: 1px } } @media (width >= 80rem) { #t { margin: 2px } } @media (400px < width <= 1000px) { #t { color: red } }", "<html><body><div id='t'>x</div></body></html>");
        assert_eq!(s.padding[0], Len::px(1.0));
        assert_eq!(s.margin[0], Len::ZERO);
        assert_eq!(s.color, Color::new(255, 0, 0, 255));
    }
}
