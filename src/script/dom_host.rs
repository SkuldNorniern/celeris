//! The live document as scripts see it. Wrappers point at node IDs in the
//! retained tree; the tree is never copied into JS objects. Element
//! wrappers share one prototype holding the methods and accessors, so a
//! wrapper costs one small object. Navigation drops the whole registry.
//!
//! Events live in JavaScript (`dom_prelude.js`): listeners are plain JS
//! functions and the host fires an event by running one line of script.
use liora::fast_hash::{HashMap as IdMap, HashSet as IdSet};
use crate::rendering::shadow::SHADOW_ROOT_TAG;
use liora::runtime::JsStr;

use super::dom_tree::{self, DOCUMENT, FRAGMENT, Forest};
use crate::dom::{Attribute, Node, NodeType};
use liora::{
    realm::Realm,
    runtime::{Heap, Value, heap::gc::GcStats},
};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

// Methods.
const GET_BY_ID: u32 = 0;
const GET_ATTRIBUTE: u32 = 1;
const HAS_ATTRIBUTE: u32 = 2;
const SET_ATTRIBUTE: u32 = 3;
const REMOVE_ATTRIBUTE: u32 = 4;
const INSERT_TEXT: u32 = 5;
const APPEND_CHILD: u32 = 6;
const REMOVE_CHILD: u32 = 7;
const INSERT_BEFORE: u32 = 8;
const REMOVE: u32 = 9;
const CONTAINS: u32 = 10;
const CLONE_NODE: u32 = 11;
const QUERY_SELECTOR: u32 = 12;
const QUERY_SELECTOR_ALL: u32 = 13;
const BY_TAG: u32 = 14;
const BY_CLASS: u32 = 15;
const MATCHES: u32 = 16;
const CLOSEST: u32 = 17;
const APPEND: u32 = 18;
const PREPEND: u32 = 19;
const INSERT_HTML: u32 = 20;
const HAS_CHILD_NODES: u32 = 21;
const NOTHING: u32 = 22;
const RECT: u32 = 23;
/// `element.__celerisImageSize()`: the `{ width, height }` of the image an `<img>` shows, once loaded.
const IMAGE_SIZE: u32 = 7029;
const REPLACE_CHILD: u32 = 24;
const CREATE_ELEMENT: u32 = 30;
const CREATE_TEXT: u32 = 31;
const CREATE_COMMENT: u32 = 32;
const CREATE_FRAGMENT: u32 = 33;
// Accessors.
const TEXT_GET: u32 = 100;
const TEXT_SET: u32 = 101;
const HTML_GET: u32 = 102;
const HTML_SET: u32 = 103;
const OUTER_HTML: u32 = 104;
const TAG_NAME: u32 = 105;
const NODE_NAME: u32 = 106;
const NODE_TYPE: u32 = 107;
const PARENT_NODE: u32 = 108;
const PARENT_ELEMENT: u32 = 109;
const CHILDREN: u32 = 110;
const CHILD_NODES: u32 = 111;
const FIRST_CHILD: u32 = 112;
const LAST_CHILD: u32 = 113;
const FIRST_ELEMENT: u32 = 114;
const LAST_ELEMENT: u32 = 115;
const NEXT_SIBLING: u32 = 116;
const PREVIOUS_SIBLING: u32 = 117;
const NEXT_ELEMENT: u32 = 118;
const PREVIOUS_ELEMENT: u32 = 119;
const ELEMENT_COUNT: u32 = 120;
const STYLE: u32 = 121;
const CLASS_LIST: u32 = 122;
const DATA_GET: u32 = 123;
const DATA_SET: u32 = 124;
const OWNER_DOCUMENT: u32 = 125;
const IS_CONNECTED: u32 = 126;
const ATTRIBUTE_NAMES: u32 = 127;
const BODY: u32 = 200;
const HEAD: u32 = 201;
const DOCUMENT_ELEMENT: u32 = 202;
const TITLE_GET: u32 = 203;
const TITLE_SET: u32 = 204;
const CSS_TEXT_GET: u32 = 300;
const CSS_TEXT_SET: u32 = 301;
const STYLE_SET_PROPERTY: u32 = 302;
const STYLE_GET_PROPERTY: u32 = 303;
const STYLE_LENGTH: u32 = 305;
const STYLE_ITEM: u32 = 306;
const STYLE_PRIORITY: u32 = 307;
const STYLE_REMOVE_PROPERTY: u32 = 304;
const CLASS_ADD: u32 = 310;
const CLASS_REMOVE: u32 = 311;
const CLASS_TOGGLE: u32 = 312;
const CLASS_CONTAINS: u32 = 313;
const CLASS_LENGTH: u32 = 314;
const REFLECT_GET: u32 = 1000;
const REFLECT_SET: u32 = 2000;
const FLAG_GET: u32 = 3000;
const FLAG_SET: u32 = 4000;
const STYLE_GET: u32 = 5000;
const STYLE_SET: u32 = 6000;
/// The node ID of an element wrapper (`__celeris_node()`), for frame messaging.
const NODE_ID: u32 = 7000;
/// `document.__celeris_wrap(node)`: the wrapper object of a node, for pointer events.
const WRAP_NODE: u32 = 7001;
/// `document.__celerisNodeAt(x, y)`: the element painted at a point of the page (window pixels).
const NODE_AT: u32 = 7031;
/// `document.__celerisShowMedia(node, player, width, height)`: the element shows the player's picture.
const SHOW_MEDIA: u32 = 7041;
/// `getElementsByTagName` that looks into shadow trees too.
const EVERY: u32 = 7042;
/// The element that stands for a host's shadow root.
const SHADOW: u32 = 7043;
/// The element above, going from a shadow tree to its host.
const UP: u32 = 7044;
/// `classList.value`, read and written; `element.classList = text` and `element.style = text`.
const CLASS_VALUE: u32 = 7045;
const CLASS_VALUE_SET: u32 = 7046;
const CLASS_LIST_SET: u32 = 7047;
const STYLE_TEXT_SET: u32 = 7048;
/// `element.__celerisDeclared(property)`: its computed value, unless that is the initial one.
const DECLARED: u32 = 7002;
/// `control.__celerisFaults()`: the constraints it fails as `forms::fault` bits, and 65536 when it is
/// checked at all.
const FAULTS: u32 = 7007;
/// `control.__celerisValidationMessage()`: the message for the failed constraint, in the page's language.
const VALIDATION_MESSAGE: u32 = 7023;
/// `control.__celerisSetMessage(text)`: the message a page gives a control, empty for none.
const SET_MESSAGE: u32 = 7060;
/// `input.__celerisTyped`: the field's text as typed, which need not be a value of its type.
const TYPED_GET: u32 = 7061;
const TYPED_SET: u32 = 7062;
/// `element.__celerisAnimate(key, css, delay, duration, iterations, start, direction, fill, current, rate)`:
/// starts or changes an animation (see `motion_prelude.js`); with the key alone, ends it.
const ANIMATE: u32 = 7063;
/// `element.__celerisSetFormValue(name, value, ...)`: what a custom element submits.
const SET_FORM_VALUE: u32 = 7064;
/// `element.__celerisSetStates(text)`: a custom element's states, one on each line.
const SET_STATES: u32 = 7065;
const INNER_TEXT_GET: u32 = 7066;
/// `document.__celerisFonts(what, ...)`, for fonts_prelude.js.
const FONTS: u32 = 7067;
/// Letters and pictures for canvases: `document.__celerisCanvas(action, ...)`, see `canvas_prelude.js`.
pub(super) const CANVAS_SOURCE: u32 = 7068;
/// `document.__celerisSetAdoptedCss(text, root)`: adds the rules of CSS text to the page or to a shadow root.
const SET_ADOPTED_CSS: u32 = 7003;
/// `document.__celerisParseCss(text)`: the rules of CSS text as JSON, for the CSSOM.
const PARSE_CSS: u32 = 7004;
/// `document.__celerisScroll(mode, x, y)`: mode 0 reads the offset as "x,y"; 1 sets it;
/// 2 scrolls it by (x, y); 3 adds the page's height to the result. Returns the offset after the call.
const SCROLL_POS: u32 = 7005;
/// `element.__celerisHasBox()`: whether the layout has a box for the element.
const HAS_BOX: u32 = 7030;
/// `offsetWidth` and the other whole-number measures of an element's box.
const OFFSET_PARENT: u32 = 7049;
const OFFSET_LEFT: u32 = 7050;
const OFFSET_TOP: u32 = 7051;
const OFFSET_WIDTH: u32 = 7052;
const OFFSET_HEIGHT: u32 = 7053;
const CLIENT_LEFT: u32 = 7054;
const CLIENT_TOP: u32 = 7055;
const CLIENT_WIDTH: u32 = 7056;
const CLIENT_HEIGHT: u32 = 7057;
const SCROLL_WIDTH: u32 = 7058;
const SCROLL_HEIGHT: u32 = 7059;
/// `element.__celerisEdges()`: its border widths, then its padding (top, right, bottom, left).
const EDGES: u32 = 7033;
/// `element.__celerisScrollBox([y])`: "scrollTop,content height,height" of an overflow container
/// after scrolling it to `y`, or null for another element.
const SCROLL_BOX: u32 = 7031;
/// `document.__celerisContainers()`: the ids of the overflow containers, outer ones first.
const CONTAINERS: u32 = 7032;
/// `document.__celerisCustoms(node?)`: the elements with a custom name below `node`, or,
/// without one, those inserted or removed since the last call (undefined when none).
const CUSTOMS: u32 = 7034;
/// `(style element, kind, index, text)`: changes its sheet's rules; false when it has no sheet.
const EDIT_SHEET: u32 = 7035;
const TREE_VERSION: u32 = 7036;
/// Makes a document of its own from markup, or an empty one that takes any root element.
const PARSE_DOCUMENT: u32 = 7037;
/// Gives a node outside any document to one.
const SET_OWNER: u32 = 7038;
/// The links and scripts inserted since the last call, for their files to be loaded.
const INSERTED: u32 = 7039;
/// Lets the scripts in a copy of a template's contents run once inserted.
const STARTABLE: u32 = 7040;
/// `document.__celerisSetState(hover, active, focus, focusVisible)`: the elements (node ids, 0 for
/// none) the pointer hovers, the page is pressing and the focus is on, for `:hover`, `:active` and `:focus`.
const SET_STATE: u32 = 7006;
/// `document.__celerisAttrVersion()`: a counter bumped by every attribute write from script, so
/// the cached `attributes` maps know when they are stale.
const ATTR_VERSION: u32 = 7024;
/// Select and option accessors: `select.value`, `selectedIndex`, `options`, `selectedOptions`,
/// `length`; `option.value`, `text`, `label`, `selected` and `defaultSelected`.
const SELECT_VALUE_GET: u32 = 7008;
const SELECT_VALUE_SET: u32 = 7009;
const SELECT_INDEX_GET: u32 = 7010;
const SELECT_INDEX_SET: u32 = 7011;
const SELECT_OPTIONS: u32 = 7012;
const SELECT_SELECTED_OPTIONS: u32 = 7013;
const SELECT_LENGTH: u32 = 7014;
const OPTION_VALUE_GET: u32 = 7015;
const OPTION_VALUE_SET: u32 = 7016;
const OPTION_TEXT: u32 = 7017;
const OPTION_LABEL: u32 = 7018;
const OPTION_SELECTED_GET: u32 = 7019;
const OPTION_SELECTED_SET: u32 = 7020;
const OPTION_DEFAULT_SELECTED_GET: u32 = 7021;
const OPTION_DEFAULT_SELECTED_SET: u32 = 7022;

/// Properties that read and write an attribute of the same meaning.
const REFLECTED: &[(&str, &str)] = &[
    ("id", "id"),
    ("className", "class"),
    ("value", "value"),
    ("href", "href"),
    ("src", "src"),
    ("title", "title"),
    ("name", "name"),
    ("type", "type"),
    ("placeholder", "placeholder"),
    ("alt", "alt"),
    ("rel", "rel"),
    ("lang", "lang"),
    ("dir", "dir"),
    ("action", "action"),
    ("method", "method"),
    ("target", "target"),
    ("htmlFor", "for"),
    ("role", "role"),
    ("width", "width"),
    ("height", "height"),
];

/// Properties that are true while an attribute is present.
const FLAGS: &[(&str, &str)] = &[
    ("hidden", "hidden"),
    ("disabled", "disabled"),
    ("checked", "checked"),
    ("selected", "selected"),
    ("required", "required"),
    ("readOnly", "readonly"),
    ("multiple", "multiple"),
    ("open", "open"),
];

/// `element.style.<name>`; each writes the inline `style` attribute.
const STYLE_PROPERTIES: &[&str] = &[
    "accentColor", "alignContent", "alignItems", "alignSelf", "animation", "animationDelay", "animationDirection", "animationDuration",
    "animationFillMode", "animationIterationCount", "animationName", "animationPlayState", "animationTimingFunction", "appearance",
    "aspectRatio", "backdropFilter", "backfaceVisibility", "background", "backgroundAttachment", "backgroundBlendMode", "backgroundClip",
    "backgroundColor", "backgroundImage", "backgroundOrigin", "backgroundPosition", "backgroundPositionX", "backgroundPositionY",
    "backgroundRepeat", "backgroundSize", "blockSize", "border", "borderBlock", "borderBottom", "borderBottomColor",
    "borderBottomLeftRadius", "borderBottomRightRadius", "borderBottomStyle", "borderBottomWidth", "borderCollapse", "borderColor",
    "borderImage", "borderInline", "borderLeft", "borderLeftColor", "borderLeftStyle", "borderLeftWidth", "borderRadius", "borderRight",
    "borderRightColor", "borderRightStyle", "borderRightWidth", "borderSpacing", "borderStyle", "borderTop", "borderTopColor",
    "borderTopLeftRadius", "borderTopRightRadius", "borderTopStyle", "borderTopWidth", "borderWidth", "bottom", "boxShadow", "boxSizing",
    "captionSide", "caretColor", "clear", "clip", "clipPath", "color", "colorScheme", "columnCount", "columnGap", "columnRule",
    "columnSpan", "columnWidth", "columns", "contain", "contentVisibility", "content", "counterIncrement", "counterReset", "cssFloat",
    "cursor", "direction", "display", "emptyCells", "fill", "fillOpacity", "filter", "flex", "flexBasis", "flexDirection", "flexFlow",
    "flexGrow", "flexShrink", "flexWrap", "float", "font", "fontFamily", "fontFeatureSettings", "fontKerning", "fontSize", "fontStretch",
    "fontStyle", "fontVariant", "fontVariationSettings", "fontWeight", "gap", "grid", "gridArea", "gridAutoColumns", "gridAutoFlow",
    "gridAutoRows", "gridColumn", "gridColumnEnd", "gridColumnGap", "gridColumnStart", "gridGap", "gridRow", "gridRowEnd", "gridRowGap",
    "gridRowStart", "gridTemplate", "gridTemplateAreas", "gridTemplateColumns", "gridTemplateRows", "height", "hyphens", "imageRendering",
    "inlineSize", "inset", "insetBlock", "insetInline", "insetInlineEnd", "insetInlineStart", "isolation", "justifyContent", "justifyItems",
    "justifySelf", "left", "letterSpacing", "lineBreak", "lineHeight", "listStyle", "listStyleImage", "listStylePosition", "listStyleType",
    "margin", "marginBlock", "marginBlockEnd", "marginBlockStart", "marginBottom", "marginInline", "marginInlineEnd", "marginInlineStart",
    "marginLeft", "marginRight", "marginTop", "mask", "maskImage", "maskPosition", "maskRepeat", "maskSize", "maxBlockSize", "maxHeight",
    "maxInlineSize", "maxWidth", "minBlockSize", "minHeight", "minInlineSize", "minWidth", "mixBlendMode", "objectFit", "objectPosition",
    "opacity", "order", "orphans", "outline", "outlineColor", "outlineOffset", "outlineStyle", "outlineWidth", "overflow", "overflowAnchor",
    "overflowWrap", "overflowX", "overflowY", "overscrollBehavior", "overscrollBehaviorX", "overscrollBehaviorY", "padding", "paddingBlock",
    "paddingBlockEnd", "paddingBlockStart", "paddingBottom", "paddingInline", "paddingInlineEnd", "paddingInlineStart", "paddingLeft",
    "paddingRight", "paddingTop", "placeContent", "placeItems", "placeSelf", "pointerEvents", "position", "quotes", "resize", "right",
    "rotate", "rowGap", "scale", "scrollBehavior", "scrollMargin", "scrollMarginTop", "scrollPadding", "scrollPaddingTop",
    "scrollSnapAlign", "scrollSnapType", "scrollbarColor", "scrollbarGutter", "scrollbarWidth", "stroke", "strokeDasharray",
    "strokeDashoffset", "strokeLinecap", "strokeLinejoin", "strokeOpacity", "strokeWidth", "tabSize", "tableLayout", "textAlign",
    "textAlignLast", "textAnchor", "textDecoration", "textDecorationColor", "textDecorationLine", "textDecorationStyle",
    "textDecorationThickness", "textIndent", "textOverflow", "textRendering", "textShadow", "textTransform", "textUnderlineOffset",
    "textWrap", "top", "touchAction", "transform", "transformBox", "transformOrigin", "transformStyle", "transition", "transitionDelay",
    "transitionDuration", "transitionProperty", "transitionTimingFunction", "translate", "unicodeBidi", "userSelect", "verticalAlign",
    "visibility", "whiteSpace", "widows", "width", "willChange", "wordBreak", "wordSpacing", "wordWrap", "writingMode", "zIndex", "zoom",
    "webkitAlignContent", "webkitAlignItems", "webkitAlignSelf", "webkitAnimation", "webkitAnimationDelay", "webkitAnimationDuration",
    "webkitAnimationName", "webkitAppearance", "webkitBackfaceVisibility", "webkitBackgroundClip", "webkitBackgroundSize",
    "webkitBorderRadius", "webkitBoxOrient", "webkitBoxShadow", "webkitBoxSizing", "webkitClipPath", "webkitFilter", "webkitFlex",
    "webkitFlexDirection", "webkitFlexGrow", "webkitFlexShrink", "webkitFlexWrap", "webkitFontSmoothing", "webkitJustifyContent",
    "webkitLineClamp", "webkitMask", "webkitMaskImage", "webkitMaskPosition", "webkitMaskRepeat", "webkitMaskSize",
    "webkitOverflowScrolling", "webkitTapHighlightColor", "webkitTextFillColor", "webkitTextSizeAdjust", "webkitTextStroke",
    "webkitTransform", "webkitTransformOrigin", "webkitTransition", "webkitTransitionDelay", "webkitTransitionDuration",
    "webkitTransitionProperty", "webkitTransitionTimingFunction", "webkitUserDrag", "webkitUserSelect",
];

pub(super) struct DocumentHost {
    root: Rc<RefCell<Node>>,
    /// What URL-valued attributes (`src`, `href`, `action`) resolve against.
    base: Option<crate::url::Url>,
    detached: RefCell<dom_tree::Detached>,
    /// Where nodes were last seen, so finding one does not search the page.
    node_hints: dom_tree::Hints,
    document: usize,
    protos: Prototypes,
    style_proto: usize,
    class_proto: usize,
    /// Node ID -> wrapper object.
    wrappers: RefCell<IdMap<usize, usize>>,
    /// Wrapper object -> node ID.
    nodes: RefCell<IdMap<usize, usize>>,
    /// `style` and `classList` objects -> the node they belong to.
    styles: RefCell<IdMap<usize, usize>>,
    class_lists: RefCell<IdMap<usize, usize>>,
    style_of: RefCell<IdMap<usize, usize>>,
    class_list_of: RefCell<IdMap<usize, usize>>,
    /// Bumped by every attribute write (see `ATTR_VERSION`).
    attr_version: std::cell::Cell<u64>,
    /// Bumped by every change of the tree (any node handed out for mutation).
    tree_version: std::cell::Cell<u64>,
    /// The `children` and `childNodes` arrays of each element, with the tree version they were made at.
    child_lists: RefCell<IdMap<(usize, bool), (u64, Value)>>,
    /// The page's layout: element geometry is read through it, and DOM changes mark it dirty.
    layout: Option<Rc<crate::rendering::LayoutService>>,
    /// `<script>` elements made by `createElement`: they run once inserted.
    created_scripts: RefCell<Vec<usize>>,
    /// Custom-named elements the page inserted or removed; `None` until it defines one.
    customs: RefCell<Option<Rc<RefCell<Vec<usize>>>>>,
    /// Images whose `load` or `error` is still to come: they stay alive without a reference.
    loading: RefCell<IdSet<usize>>,
    /// Whether scripts made a document besides the page's.
    other_documents: std::cell::Cell<bool>,
    /// Roots of detached trees that belong to such a document -> that document.
    owners: RefCell<IdMap<usize, usize>>,
    /// Links and scripts whose files are to be loaded, as they came into the document.
    loads: RefCell<Vec<dom_tree::Load>>,
    /// Every id and name an element had so far: other names need no search (see `named`).
    names: RefCell<HashSet<String>>,
}

/// The DOM interface prototypes node wrappers are created with.
struct Prototypes {
    document: usize,
    text: usize,
    comment: usize,
    fragment: usize,
    html_element: usize,
    unknown: usize,
    svg_element: usize,
    svg_svg: usize,
    node_list: usize,
    html_collection: usize,
    /// Lowercase tag name -> its interface's prototype.
    by_tag: HashMap<&'static str, usize>,
}

/// HTML elements with their own interface; any other known tag is a plain
/// `HTMLElement`.
const HTML_INTERFACES: &[(&str, &[&str])] = &[
    ("HTMLAnchorElement", &["a"]),
    ("HTMLAreaElement", &["area"]),
    ("HTMLAudioElement", &["audio"]),
    ("HTMLBRElement", &["br"]),
    ("HTMLBaseElement", &["base"]),
    ("HTMLBodyElement", &["body"]),
    ("HTMLButtonElement", &["button"]),
    ("HTMLCanvasElement", &["canvas"]),
    ("HTMLDListElement", &["dl"]),
    ("HTMLDataElement", &["data"]),
    ("HTMLDataListElement", &["datalist"]),
    ("HTMLDetailsElement", &["details"]),
    ("HTMLDialogElement", &["dialog"]),
    ("HTMLDivElement", &["div"]),
    ("HTMLEmbedElement", &["embed"]),
    ("HTMLFieldSetElement", &["fieldset"]),
    ("HTMLFormElement", &["form"]),
    ("HTMLHRElement", &["hr"]),
    ("HTMLHeadElement", &["head"]),
    ("HTMLHeadingElement", &["h1", "h2", "h3", "h4", "h5", "h6"]),
    ("HTMLHtmlElement", &["html"]),
    ("HTMLIFrameElement", &["iframe"]),
    ("HTMLImageElement", &["img"]),
    ("HTMLInputElement", &["input"]),
    ("HTMLLIElement", &["li"]),
    ("HTMLLabelElement", &["label"]),
    ("HTMLLegendElement", &["legend"]),
    ("HTMLLinkElement", &["link"]),
    ("HTMLMapElement", &["map"]),
    ("HTMLMetaElement", &["meta"]),
    ("HTMLMeterElement", &["meter"]),
    ("HTMLModElement", &["del", "ins"]),
    ("HTMLOListElement", &["ol"]),
    ("HTMLObjectElement", &["object"]),
    ("HTMLOptGroupElement", &["optgroup"]),
    ("HTMLOptionElement", &["option"]),
    ("HTMLOutputElement", &["output"]),
    ("HTMLParagraphElement", &["p"]),
    ("HTMLParamElement", &["param"]),
    ("HTMLPictureElement", &["picture"]),
    ("HTMLPreElement", &["pre", "listing", "xmp"]),
    ("HTMLProgressElement", &["progress"]),
    ("HTMLQuoteElement", &["q", "blockquote"]),
    ("HTMLScriptElement", &["script"]),
    ("HTMLSelectElement", &["select"]),
    ("HTMLSlotElement", &["slot"]),
    ("HTMLSourceElement", &["source"]),
    ("HTMLSpanElement", &["span"]),
    ("HTMLStyleElement", &["style"]),
    ("HTMLTableCaptionElement", &["caption"]),
    ("HTMLTableCellElement", &["td", "th"]),
    ("HTMLTableColElement", &["col", "colgroup"]),
    ("HTMLTableElement", &["table"]),
    ("HTMLTableRowElement", &["tr"]),
    ("HTMLTableSectionElement", &["thead", "tbody", "tfoot"]),
    ("HTMLTemplateElement", &["template"]),
    ("HTMLTextAreaElement", &["textarea"]),
    ("HTMLTimeElement", &["time"]),
    ("HTMLTitleElement", &["title"]),
    ("HTMLTrackElement", &["track"]),
    ("HTMLUListElement", &["ul"]),
    ("HTMLVideoElement", &["video"]),
    ("ShadowRoot", &[SHADOW_ROOT_TAG]),
];

/// Tags that are `HTMLElement` itself rather than `HTMLUnknownElement`.
const PLAIN_HTML_TAGS: &[&str] = &[
    "abbr", "address", "article", "aside", "b", "bdi", "bdo", "cite", "code", "dd", "dfn", "dt", "em",
    "figcaption", "figure", "footer", "header", "hgroup", "i", "kbd", "main", "mark", "nav", "noscript", "rp",
    "rt", "ruby", "s", "samp", "search", "section", "small", "strong", "sub", "summary", "sup", "u", "var",
    "wbr", "center", "nobr", "acronym", "big", "tt", "strike", "font", "marquee", "menu",
];

/// A constructor object for an interface whose prototype is `proto`.
fn interface(realm: &mut Realm, name: &str, proto: usize) -> usize {
    let heap = realm.heap_mut();
    let constructor = heap.alloc_object();
    heap.set_prop(constructor, "prototype", Value::Object(proto));
    heap.set_prop(proto, "constructor", Value::Object(constructor));
    heap.set_prop(constructor, "name", Value::String(JsStr::from(name.to_string())));
    realm.set_global(name, Value::Object(constructor));
    constructor
}

fn methods(heap: &mut Heap, object: usize, list: &[(u32, &str, u16)]) {
    for (binding, name, length) in list {
        let function = heap.alloc_host_function(*binding, name, *length);
        heap.set_prop(object, name, function);
    }
}

fn accessors(heap: &mut Heap, object: usize, list: &[(&str, u32, Option<u32>)]) {
    for (name, get, set) in list {
        heap.define_host_accessor(object, name, Some(*get), *set);
    }
}

impl DocumentHost {
    pub(super) fn install(
        realm: &mut Realm,
        root: Rc<RefCell<Node>>,
        base_url: &str,
        layout: Option<Rc<crate::rendering::LayoutService>>,
    ) -> Self {
        let base = crate::url::Url::parse(&crate::document_base(&root.borrow(), base_url)).ok();
        let heap = realm.heap_mut();
        // EventTarget <- Node <- CharacterData <- Text / Comment,
        //                     <- Element <- HTMLElement / SVGElement,
        //                     <- DocumentFragment, Document.
        let event_target_proto = heap.alloc_object();
        let node_proto = heap.alloc_object_with_prototype(Some(event_target_proto));
        methods(heap, node_proto, &[
            (APPEND_CHILD, "appendChild", 1),
            (REMOVE_CHILD, "removeChild", 1),
            (INSERT_BEFORE, "insertBefore", 2),
            (REPLACE_CHILD, "replaceChild", 2),
            (CONTAINS, "contains", 1),
            (CLONE_NODE, "cloneNode", 1),
            (HAS_CHILD_NODES, "hasChildNodes", 0),
            (EVERY, "__celerisEvery", 1),
        ]);
        accessors(heap, node_proto, &[
            ("__celerisShadow", SHADOW, None),
            ("__celerisUp", UP, None),
            ("textContent", TEXT_GET, Some(TEXT_SET)),
            ("nodeName", NODE_NAME, None),
            ("nodeType", NODE_TYPE, None),
            ("parentNode", PARENT_NODE, None),
            ("parentElement", PARENT_ELEMENT, None),
            ("childNodes", CHILD_NODES, None),
            ("firstChild", FIRST_CHILD, None),
            ("lastChild", LAST_CHILD, None),
            ("nextSibling", NEXT_SIBLING, None),
            ("previousSibling", PREVIOUS_SIBLING, None),
            ("ownerDocument", OWNER_DOCUMENT, None),
            ("isConnected", IS_CONNECTED, None),
            ("nodeValue", DATA_GET, Some(DATA_SET)),
        ]);
        for (name, value) in [
            ("ELEMENT_NODE", 1), ("ATTRIBUTE_NODE", 2), ("TEXT_NODE", 3), ("CDATA_SECTION_NODE", 4),
            ("PROCESSING_INSTRUCTION_NODE", 7), ("COMMENT_NODE", 8), ("DOCUMENT_NODE", 9),
            ("DOCUMENT_TYPE_NODE", 10), ("DOCUMENT_FRAGMENT_NODE", 11),
            ("DOCUMENT_POSITION_DISCONNECTED", 1), ("DOCUMENT_POSITION_PRECEDING", 2),
            ("DOCUMENT_POSITION_FOLLOWING", 4), ("DOCUMENT_POSITION_CONTAINS", 8),
            ("DOCUMENT_POSITION_CONTAINED_BY", 16),
        ] {
            heap.set_prop(node_proto, name, Value::Int(value));
        }
        // Members of the ChildNode and NonDocumentTypeChildNode mixins.
        let child_members = |heap: &mut Heap, proto: usize| {
            methods(heap, proto, &[(REMOVE, "remove", 0)]);
            accessors(heap, proto, &[
                ("nextElementSibling", NEXT_ELEMENT, None),
                ("previousElementSibling", PREVIOUS_ELEMENT, None),
            ]);
        };
        let character_data_proto = heap.alloc_object_with_prototype(Some(node_proto));
        accessors(heap, character_data_proto, &[("data", DATA_GET, Some(DATA_SET))]);
        child_members(heap, character_data_proto);
        let text_proto = heap.alloc_object_with_prototype(Some(character_data_proto));
        let cdata_proto = heap.alloc_object_with_prototype(Some(text_proto));
        let comment_proto = heap.alloc_object_with_prototype(Some(character_data_proto));
        let instruction_proto = heap.alloc_object_with_prototype(Some(character_data_proto));
        // Members of the ParentNode mixin.
        let parent_members = |heap: &mut Heap, proto: usize| {
            methods(heap, proto, &[
                (QUERY_SELECTOR, "querySelector", 1),
                (QUERY_SELECTOR_ALL, "querySelectorAll", 1),
                (APPEND, "append", 1),
                (PREPEND, "prepend", 1),
            ]);
            accessors(heap, proto, &[
                ("children", CHILDREN, None),
                ("firstElementChild", FIRST_ELEMENT, None),
                ("lastElementChild", LAST_ELEMENT, None),
                ("childElementCount", ELEMENT_COUNT, None),
            ]);
        };
        let fragment_proto = heap.alloc_object_with_prototype(Some(node_proto));
        parent_members(heap, fragment_proto);
        methods(heap, fragment_proto, &[(GET_BY_ID, "getElementById", 1)]);
        let element_proto = heap.alloc_object_with_prototype(Some(node_proto));
        parent_members(heap, element_proto);
        child_members(heap, element_proto);
        methods(heap, element_proto, &[
            (NODE_ID, "__celeris_node", 0),
            (GET_ATTRIBUTE, "getAttribute", 1),
            (ATTRIBUTE_NAMES, "getAttributeNames", 0),
            (HAS_ATTRIBUTE, "hasAttribute", 1),
            (SET_ATTRIBUTE, "setAttribute", 2),
            (REMOVE_ATTRIBUTE, "removeAttribute", 1),
            (INSERT_TEXT, "insertAdjacentText", 2),
            (INSERT_HTML, "insertAdjacentHTML", 2),
            (BY_TAG, "getElementsByTagName", 1),
            (BY_CLASS, "getElementsByClassName", 1),
            (MATCHES, "matches", 1),
            (CLOSEST, "closest", 1),
            (NOTHING, "focus", 0),
            (NOTHING, "blur", 0),
            (NOTHING, "scrollIntoView", 0),
            (RECT, "getBoundingClientRect", 0),
            (HAS_BOX, "__celerisHasBox", 0),
            (EDGES, "__celerisEdges", 0),
            (SCROLL_BOX, "__celerisScrollBox", 1),
            (IMAGE_SIZE, "__celerisImageSize", 0),
            (DECLARED, "__celerisDeclared", 1),
            (FAULTS, "__celerisFaults", 0),
            (SET_MESSAGE, "__celerisSetMessage", 1),
            (ANIMATE, "__celerisAnimate", 10),
            (SET_FORM_VALUE, "__celerisSetFormValue", 2),
            (SET_STATES, "__celerisSetStates", 1),
            (VALIDATION_MESSAGE, "__celerisValidationMessage", 0),
        ]);
        accessors(heap, element_proto, &[
            ("innerText", INNER_TEXT_GET, Some(TEXT_SET)),
            ("__celerisTyped", TYPED_GET, Some(TYPED_SET)),
            ("offsetParent", OFFSET_PARENT, None),
            ("offsetLeft", OFFSET_LEFT, None),
            ("offsetTop", OFFSET_TOP, None),
            ("offsetWidth", OFFSET_WIDTH, None),
            ("offsetHeight", OFFSET_HEIGHT, None),
            ("clientLeft", CLIENT_LEFT, None),
            ("clientTop", CLIENT_TOP, None),
            ("clientWidth", CLIENT_WIDTH, None),
            ("clientHeight", CLIENT_HEIGHT, None),
            ("scrollWidth", SCROLL_WIDTH, None),
            ("scrollHeight", SCROLL_HEIGHT, None),
            ("innerHTML", HTML_GET, Some(HTML_SET)),
            ("outerHTML", OUTER_HTML, None),
            ("tagName", TAG_NAME, None),
            ("style", STYLE, Some(STYLE_TEXT_SET)),
            ("classList", CLASS_LIST, Some(CLASS_LIST_SET)),
        ]);
        for (index, (name, _)) in REFLECTED.iter().enumerate() {
            let index = index as u32;
            heap.define_host_accessor(element_proto, name, Some(REFLECT_GET + index), Some(REFLECT_SET + index));
        }
        for (index, (name, _)) in FLAGS.iter().enumerate() {
            let index = index as u32;
            heap.define_host_accessor(element_proto, name, Some(FLAG_GET + index), Some(FLAG_SET + index));
        }

        let style_proto = heap.alloc_object();
        for (index, name) in STYLE_PROPERTIES.iter().enumerate() {
            let index = index as u32;
            heap.define_host_accessor(style_proto, name, Some(STYLE_GET + index), Some(STYLE_SET + index));
            let dashed = dom_tree::css_name(name);
            if dashed.contains('-') && !name.starts_with("webkit") {
                heap.define_host_accessor(style_proto, &dashed, Some(STYLE_GET + index), Some(STYLE_SET + index));
            }
        }
        heap.define_host_accessor(style_proto, "cssText", Some(CSS_TEXT_GET), Some(CSS_TEXT_SET));
        methods(heap, style_proto, &[
            (STYLE_SET_PROPERTY, "setProperty", 2),
            (STYLE_GET_PROPERTY, "getPropertyValue", 1),
            (STYLE_REMOVE_PROPERTY, "removeProperty", 1),
            (STYLE_PRIORITY, "getPropertyPriority", 1),
            (STYLE_ITEM, "item", 1),
        ]);
        heap.define_host_accessor(style_proto, "length", Some(STYLE_LENGTH), None);

        let class_proto = heap.alloc_object();
        methods(heap, class_proto, &[
            (CLASS_ADD, "add", 1),
            (CLASS_REMOVE, "remove", 1),
            (CLASS_TOGGLE, "toggle", 1),
            (CLASS_CONTAINS, "contains", 1),
        ]);
        heap.define_host_accessor(class_proto, "length", Some(CLASS_LENGTH), None);
        heap.define_host_accessor(class_proto, "value", Some(CLASS_VALUE), Some(CLASS_VALUE_SET));

        let document = heap.alloc_object();
        methods(heap, document, &[
            (WRAP_NODE, "__celeris_wrap", 1),
            (NODE_AT, "__celerisNodeAt", 2),
            (SHOW_MEDIA, "__celerisShowMedia", 4),
            (SET_ADOPTED_CSS, "__celerisSetAdoptedCss", 2),
            (PARSE_CSS, "__celerisParseCss", 1),
            (SCROLL_POS, "__celerisScroll", 3),
            (CONTAINERS, "__celerisContainers", 0),
            (CUSTOMS, "__celerisCustoms", 1),
            (SET_STATE, "__celerisSetState", 4),
            (ATTR_VERSION, "__celerisAttrVersion", 0),
            (FONTS, "__celerisFonts", 6),
            (CANVAS_SOURCE, "__celerisCanvas", 10),
            (EDIT_SHEET, "__celerisEditSheet", 4),
            (TREE_VERSION, "__celerisTreeVersion", 0),
            (PARSE_DOCUMENT, "__celerisParseDocument", 2),
            (SET_OWNER, "__celerisSetOwner", 2),
            (INSERTED, "__celerisInserted", 0),
            (STARTABLE, "__celerisStartable", 1),
        ]);
        // The document is a node too: it gets the Node and ParentNode
        // members (not Element's).
        let document_proto = heap.alloc_object();
        methods(heap, document_proto, &[
            (GET_BY_ID, "getElementById", 1),
            (CREATE_ELEMENT, "createElement", 1),
            (CREATE_TEXT, "createTextNode", 1),
            (CREATE_COMMENT, "createComment", 1),
            (CREATE_FRAGMENT, "createDocumentFragment", 0),
            (QUERY_SELECTOR, "querySelector", 1),
            (QUERY_SELECTOR_ALL, "querySelectorAll", 1),
            (BY_TAG, "getElementsByTagName", 1),
            (EVERY, "__celerisEvery", 1),
            (BY_CLASS, "getElementsByClassName", 1),
            (CONTAINS, "contains", 1),
            (APPEND_CHILD, "appendChild", 1),
            (REMOVE_CHILD, "removeChild", 1),
            (INSERT_BEFORE, "insertBefore", 2),
            (REPLACE_CHILD, "replaceChild", 2),
            (CLONE_NODE, "cloneNode", 1),
            (APPEND, "append", 1),
            (PREPEND, "prepend", 1),
            (HAS_CHILD_NODES, "hasChildNodes", 0),
        ]);
        accessors(heap, document_proto, &[
            ("body", BODY, None),
            ("head", HEAD, None),
            ("documentElement", DOCUMENT_ELEMENT, None),
            ("title", TITLE_GET, Some(TITLE_SET)),
            ("childNodes", CHILD_NODES, None),
            ("children", CHILDREN, None),
            ("firstChild", FIRST_CHILD, None),
            ("lastChild", LAST_CHILD, None),
            ("firstElementChild", FIRST_ELEMENT, None),
            ("lastElementChild", LAST_ELEMENT, None),
            ("childElementCount", ELEMENT_COUNT, None),
        ]);
        heap.set_prototype(document_proto, Some(node_proto));
        heap.set_prototype(document, Some(document_proto));
        heap.set_prop(document, "nodeType", Value::Int(9));
        heap.set_prop(document, "nodeName", Value::String("#document".into()));

        let node_list_proto = heap.alloc_object();
        let html_collection_proto = heap.alloc_object();
        let html_element_proto = heap.alloc_object_with_prototype(Some(element_proto));
        let unknown_proto = heap.alloc_object_with_prototype(Some(html_element_proto));
        let svg_element_proto = heap.alloc_object_with_prototype(Some(element_proto));
        let svg_graphics_proto = heap.alloc_object_with_prototype(Some(svg_element_proto));
        let svg_svg_proto = heap.alloc_object_with_prototype(Some(svg_graphics_proto));
        let mut by_tag = HashMap::new();
        let mut tag_interfaces = Vec::new();
        for (name, tags) in HTML_INTERFACES {
            // Audio and video share HTMLMediaElement.
            let proto = heap.alloc_object_with_prototype(Some(html_element_proto));
            for tag in *tags {
                by_tag.insert(*tag, proto);
            }
            tag_interfaces.push((*name, proto));
        }
        for tag in PLAIN_HTML_TAGS {
            by_tag.insert(*tag, html_element_proto);
        }
        let media_proto = heap.alloc_object_with_prototype(Some(html_element_proto));
        for tag in ["audio", "video"] {
            if let Some(proto) = by_tag.get(tag) {
                heap.set_prototype(*proto, Some(media_proto));
            }
        }
        if let Some(&select_proto) = by_tag.get("select") {
            accessors(heap, select_proto, &[
                ("value", SELECT_VALUE_GET, Some(SELECT_VALUE_SET)),
                ("selectedIndex", SELECT_INDEX_GET, Some(SELECT_INDEX_SET)),
                ("options", SELECT_OPTIONS, None),
                ("selectedOptions", SELECT_SELECTED_OPTIONS, None),
                ("length", SELECT_LENGTH, None),
            ]);
        }
        if let Some(&option_proto) = by_tag.get("option") {
            accessors(heap, option_proto, &[
                ("value", OPTION_VALUE_GET, Some(OPTION_VALUE_SET)),
                ("text", OPTION_TEXT, None),
                ("label", OPTION_LABEL, None),
                ("selected", OPTION_SELECTED_GET, Some(OPTION_SELECTED_SET)),
                ("defaultSelected", OPTION_DEFAULT_SELECTED_GET, Some(OPTION_DEFAULT_SELECTED_SET)),
            ]);
        }
        realm.set_global("document", Value::Object(document));
        for (name, proto) in [
            ("EventTarget", event_target_proto),
            ("Node", node_proto),
            ("CharacterData", character_data_proto),
            ("Text", text_proto),
            ("CDATASection", cdata_proto),
            ("Comment", comment_proto),
            ("ProcessingInstruction", instruction_proto),
            ("DocumentFragment", fragment_proto),
            ("Document", document_proto),
            ("Element", element_proto),
            ("HTMLElement", html_element_proto),
            ("HTMLUnknownElement", unknown_proto),
            ("HTMLMediaElement", media_proto),
            ("SVGElement", svg_element_proto),
            ("SVGGraphicsElement", svg_graphics_proto),
            ("SVGSVGElement", svg_svg_proto),
            ("NodeList", node_list_proto),
            ("HTMLCollection", html_collection_proto),
        ]
        .into_iter()
        .chain(tag_interfaces)
        {
            let constructor = interface(realm, name, proto);
            if name != "Node" {
                continue;
            }
            let heap = realm.heap_mut();
            for name in ["ELEMENT_NODE", "TEXT_NODE", "COMMENT_NODE", "DOCUMENT_NODE", "DOCUMENT_FRAGMENT_NODE", "ATTRIBUTE_NODE", "CDATA_SECTION_NODE", "PROCESSING_INSTRUCTION_NODE", "DOCUMENT_TYPE_NODE"] {
                let value = heap.get_prop(node_proto, name);
                heap.set_prop(constructor, name, value);
            }
        }
        Self {
            root,
            base,
            detached: RefCell::default(),
            node_hints: dom_tree::Hints::default(),
            customs: RefCell::default(),
            document,
            protos: Prototypes {
                document: document_proto,
                text: text_proto,
                comment: comment_proto,
                fragment: fragment_proto,
                html_element: html_element_proto,
                unknown: unknown_proto,
                svg_element: svg_element_proto,
                svg_svg: svg_svg_proto,
                node_list: node_list_proto,
                html_collection: html_collection_proto,
                by_tag,
            },
            style_proto,
            class_proto,
            wrappers: RefCell::default(),
            nodes: RefCell::default(),
            styles: RefCell::default(),
            class_lists: RefCell::default(),
            style_of: RefCell::default(),
            class_list_of: RefCell::default(),
            attr_version: std::cell::Cell::new(0),
            tree_version: std::cell::Cell::new(0),
            child_lists: RefCell::default(),
            layout,
            created_scripts: RefCell::new(Vec::new()),
            loading: RefCell::default(),
            other_documents: std::cell::Cell::new(false),
            owners: RefCell::default(),
            loads: RefCell::default(),
            names: RefCell::default(),
        }
        .with_names(realm.heap_mut())
    }

    /// Lets scripts reach elements by name on the window, the document and forms.
    fn with_names(self, heap: &mut Heap) -> Self {
        self.note_names(&self.root.borrow());
        let global = heap.global_object();
        heap.ask_host_for_names(global);
        heap.ask_host_for_names(self.document);
        self
    }

    fn note_names(&self, root: &Node) {
        let mut names = self.names.borrow_mut();
        let mut left = vec![root];
        while let Some(node) = left.pop() {
            for attribute in ["id", "name"] {
                if let Some(name) = node.get_attribute(attribute).filter(|name| !name.is_empty() && !names.contains(*name)) {
                    names.insert(name.to_string());
                }
            }
            left.extend(node.children());
        }
    }

    /// The element or elements that `key` stands for on the window, the document or a form.
    pub(super) fn named(&self, object: usize, key: &str, heap: &mut Heap) -> Option<Value> {
        if !self.names.borrow().contains(key) {
            return None;
        }
        let named = |node: &Node, tags: &[&str]| node.get_attribute("name") == Some(key) && tags.iter().any(|tag| node.is_element(tag));
        let form = self.nodes.borrow().get(&object).copied();
        let mut found = Vec::new();
        {
            let root = self.root.borrow();
            let detached = self.detached.borrow();
            let form = form.and_then(|form| crate::find_node(&root, form).or_else(|| detached.values().find_map(|tree| crate::find_node(tree, form))));
            let mut left = vec![form.unwrap_or(&root)];
            while let Some(node) = left.pop() {
                let id = node.get_attribute("id") == Some(key);
                let wanted = if form.is_some() {
                    (id || node.get_attribute("name") == Some(key))
                        && ["input", "select", "textarea", "button", "fieldset", "output", "object"].iter().any(|tag| node.is_element(tag))
                        && !node.get_attribute("type").is_some_and(|kind| kind.eq_ignore_ascii_case("image"))
                } else if object == self.document {
                    named(node, &["form", "img", "embed", "object"])
                } else {
                    id || named(node, &["form", "img", "embed", "object"])
                };
                if wanted {
                    found.push(node.id());
                    if form.is_none() && object != self.document {
                        break;
                    }
                }
                left.extend(dom_tree::light(node).iter().rev());
            }
        }
        match found[..] {
            [] => None,
            [one] => Some(self.wrapper(one, heap)),
            _ => Some(self.list(found, false, heap)),
        }
    }

    fn with_forest<R>(&self, work: impl FnOnce(&mut Forest<'_>) -> R) -> R {
        let mut root = self.root.borrow_mut();
        let mut detached = self.detached.borrow_mut();
        let customs = self.customs.borrow().clone();
        let mut forest = Forest { root: &mut root, detached: &mut detached, hints: &self.node_hints, mutated: false, layout_touched: false, customs: customs.as_deref(), loads: Some(&self.loads) };
        let result = work(&mut forest);
        // Only a forest that handed out a node for mutation can change the layout;
        // queries leave a clean layout alone.
        if forest.mutated {
            self.tree_version.set(self.tree_version.get() + 1);
            // Writes to detached trees (not yet inserted, or removed) cannot change the layout.
            if forest.layout_touched
                && let Some(layout) = &self.layout
            {
                layout.mark_dirty();
            }
        }
        result
    }

    /// Whether the tree's root is the document node itself rather than
    /// its `<html>` element.
    fn root_is_document(&self) -> bool {
        self.root.borrow().is_element(DOCUMENT)
    }

    fn wrapper(&self, id: usize, heap: &mut Heap) -> Value {
        if id == self.root.borrow().id() && self.root_is_document() {
            return Value::Object(self.document);
        }
        if let Some(object) = self.wrappers.borrow().get(&id) {
            return Value::Object(*object);
        }
        let proto = self.prototype_of(id);
        let object = heap.alloc_object_with_prototype(Some(proto));
        if self.protos.by_tag.get("form") == Some(&proto) {
            heap.ask_host_for_names(object);
        }
        self.wrappers.borrow_mut().insert(id, object);
        self.nodes.borrow_mut().insert(object, id);
        Value::Object(object)
    }

    /// The interface prototype for node `id`: by node kind, then by tag, with
    /// elements inside `<svg>` being SVG elements.
    fn prototype_of(&self, id: usize) -> usize {
        let protos = &self.protos;
        self.with_forest(|forest| {
            let Some(node) = forest.get_ref(id) else { return protos.html_element };
            if dom_tree::is_fragment(node) {
                return protos.fragment;
            }
            if node.is_element(DOCUMENT) {
                return protos.document;
            }
            let tag = match node.node_type() {
                NodeType::Text(_) => return protos.text,
                NodeType::Comment(_) => return protos.comment,
                NodeType::Element { tag_name, .. } => tag_name.to_ascii_lowercase(),
            };
            if tag == "svg" {
                return protos.svg_svg;
            }
            let mut at = id;
            while let Some((parent, _)) = forest.parent_of(at) {
                if forest.get_ref(parent).is_some_and(|p| p.is_element("svg")) {
                    return protos.svg_element;
                }
                at = parent;
            }
            if let Some(proto) = protos.by_tag.get(tag.as_str()) {
                return *proto;
            }
            // Custom elements (names with a hyphen) are HTMLElements.
            if tag.contains('-') { protos.html_element } else { protos.unknown }
        })
    }

    /// The image's `load` or `error` is being fired.
    pub(super) fn image_settled(&self, id: usize) {
        self.loading.borrow_mut().remove(&id);
    }

    /// Frees what neither scripts nor the document can reach: script values, and
    /// the trees outside the document that no script holds a node of.
    pub(super) fn collect(&self, heap: &mut Heap) -> GcStats {
        /// A detached tree: it lives as a whole, once any of its objects does.
        struct Tree {
            root: usize,
            objects: Vec<Value>,
            alive: bool,
        }
        let protos = &self.protos;
        let mut held: Vec<Value> = [
            self.document,
            self.style_proto,
            self.class_proto,
            protos.document,
            protos.text,
            protos.comment,
            protos.fragment,
            protos.html_element,
            protos.unknown,
            protos.svg_element,
            protos.svg_svg,
            protos.node_list,
            protos.html_collection,
        ]
        .into_iter()
        .chain(protos.by_tag.values().copied())
        .map(Value::Object)
        .collect();
        let mut trees = Vec::new();
        {
            let (wrappers, styles, classes) = (self.wrappers.borrow(), self.style_of.borrow(), self.class_list_of.borrow());
            let loading = self.loading.borrow();
            let objects_of = |root: &Node, out: &mut Vec<Value>| {
                let mut waits = false;
                let mut left = vec![root];
                while let Some(node) = left.pop() {
                    let id = node.id();
                    out.extend([&wrappers, &styles, &classes].iter().filter_map(|of| of.get(&id)).map(|object| Value::Object(*object)));
                    waits |= loading.contains(&id);
                    left.extend(node.children());
                }
                waits
            };
            objects_of(&self.root.borrow(), &mut held);
            for (&root, node) in self.detached.borrow().iter() {
                let mut objects = Vec::new();
                let alive = objects_of(node, &mut objects);
                if alive {
                    held.append(&mut objects);
                }
                trees.push(Tree { root, objects, alive });
            }
        }
        // Everything whose object did not survive is forgotten while the marks are at hand.
        let mut object_lives: Vec<usize> = Vec::new();
        let stats = heap.collect(&mut |marks| {
            let mut found = std::mem::take(&mut held);
            for tree in trees.iter_mut().filter(|tree| !tree.alive) {
                if tree.objects.iter().any(|object| marks.is_live(object)) {
                    tree.alive = true;
                    found.append(&mut tree.objects);
                }
            }
            if found.iter().all(|value| marks.is_live(value)) {
                object_lives = self.nodes.borrow().keys().chain(self.styles.borrow().keys()).chain(self.class_lists.borrow().keys()).copied().filter(|id| marks.is_object_live(*id)).collect();
                self.child_lists.borrow_mut().retain(|_, (_, list)| marks.is_live(list));
            }
            found
        });
        let lives: IdSet<usize> = object_lives.into_iter().collect();
        for of in [&self.wrappers, &self.style_of, &self.class_list_of] {
            of.borrow_mut().retain(|_, object| lives.contains(object));
        }
        for owners in [&self.nodes, &self.styles, &self.class_lists] {
            owners.borrow_mut().retain(|object, _| lives.contains(object));
        }
        let dropped: Vec<Node> = {
            let mut detached = self.detached.borrow_mut();
            trees.iter().filter(|tree| !tree.alive).filter_map(|tree| detached.remove(&tree.root)).collect()
        };
        if !dropped.is_empty() {
            let mut hints = self.node_hints.borrow_mut();
            let mut left: Vec<&Node> = dropped.iter().collect();
            let mut gone = IdSet::default();
            while let Some(node) = left.pop() {
                hints.remove(node.id());
                gone.insert(node.id());
                left.extend(node.children());
            }
            self.created_scripts.borrow_mut().retain(|id| !gone.contains(id));
            self.owners.borrow_mut().retain(|node, document| !gone.contains(node) && !gone.contains(document));
        }
        stats
    }

    /// Whether links or scripts came into the document whose files are not asked for yet.
    pub(super) fn has_loads(&self) -> bool {
        !self.loads.borrow().is_empty()
    }

    /// The `<script>` elements scripts have created, oldest first.
    pub(super) fn created_scripts(&self) -> Vec<usize> {
        self.created_scripts.borrow().clone()
    }

    /// Points `document.currentScript` at element `node`, or at null.
    pub(super) fn set_current_script(&self, heap: &mut Heap, node: Option<usize>) {
        let value = self.wrap(node, heap);
        heap.set_prop(self.document, "currentScript", value);
    }

    /// The script object for a node of the document.
    pub(super) fn node_object(&self, id: usize, heap: &mut Heap) -> Value {
        self.wrapper(id, heap)
    }

    fn wrap(&self, id: Option<usize>, heap: &mut Heap) -> Value {
        id.map(|id| self.wrapper(id, heap)).unwrap_or(Value::Null)
    }

    /// A NodeList of the nodes, or an HTMLCollection.
    fn list(&self, ids: Vec<usize>, elements: bool, heap: &mut Heap) -> Value {
        let array = heap.alloc_list(if elements { self.protos.html_collection } else { self.protos.node_list });
        for id in ids {
            let wrapper = self.wrapper(id, heap);
            heap.array_push(array, wrapper);
        }
        Value::Array(array)
    }

    /// The node an argument wraps.
    fn node_argument(&self, args: &[Value], index: usize) -> Result<usize, Value> {
        match args.get(index) {
            Some(Value::Object(object)) if *object == self.document => Ok(self.root.borrow().id()),
            Some(Value::Object(object)) => self
                .nodes
                .borrow()
                .get(object)
                .copied()
                .ok_or_else(|| type_error("Argument is not a node")),
            _ => Err(type_error("Argument is not a node")),
        }
    }

    /// A node from a node or, for `append`/`prepend`, a string.
    fn node_or_text(&self, value: &Value) -> Result<usize, Value> {
        match value {
            Value::Object(_) => self.node_argument(std::slice::from_ref(value), 0),
            other => {
                let text = string_value(other)?;
                let node = Node::new(NodeType::Text(text));
                let id = node.id();
                self.with_forest(|forest| forest.detach(node));
                Ok(id)
            }
        }
    }

    /// What `read` gives for the image the element `id` shows, once it has loaded.
    fn loaded_image<T>(&self, id: usize, read: impl Fn(&crate::rendering::flow::LoadedImage) -> T) -> Option<T> {
        let layout = self.layout.as_ref()?;
        let of = |source: &str| layout.images.borrow().get(source).map(&read);
        let own = self.with_forest(|forest| forest.get_ref(id).and_then(crate::rendering::flow::image_source));
        own.and_then(|source| of(&source)).or_else(|| {
            let picks = crate::rendering::flow::picked_sources(&self.root.borrow(), &layout.media());
            picks.get(&id).and_then(|source| of(source))
        })
    }

    /// What a canvas needs of the document: the size and shape of text in its fonts, and the
    /// pixels of its images.
    pub(super) fn canvas_source(&self, canvases: &RefCell<crate::canvas::Canvases>, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let number = |index: usize| match args.get(index) {
            Some(Value::Int(n)) => *n as f32,
            Some(Value::Number(n)) => *n as f32,
            _ => 0.0,
        };
        let Some(layout) = &self.layout else { return Ok(Value::Undefined) };
        let backend = canvases.borrow().backend.clone();
        let action = string_argument(args, 0)?;
        if action == "picture" {
            let file = self.loaded_image(number(1) as usize, |image| (std::sync::Arc::clone(&image.data), image.readable));
            let Some(((data, readable), backend)) = file.zip(backend) else { return Ok(Value::Undefined) };
            let Some(pixels) = backend.decode(&data) else { return Ok(Value::Undefined) };
            let (width, height) = (pixels.width, pixels.height);
            let id = canvases.borrow_mut().keep(pixels, !readable);
            return Ok(if id == 0 { Value::Undefined } else { Value::String(JsStr::from(format!("{id},{width},{height}"))) });
        }
        let text = string_argument(args, 1)?;
        let (size, weight, italic) = (number(2).clamp(0.0, 10_000.0), number(3) as u16, matches!(args.get(4), Some(Value::Bool(true))));
        let families = string_argument(args, 5)?;
        let tracking = number(6);
        let style = crate::rendering::TextStyle { families: crate::fonts::family_list(&families).into(), size, weight, line_height: size, italic, tracking };
        let mut outline = backend.map(|backend| layout.outline_text(backend.as_ref(), &text, style)).unwrap_or_default();
        if action == "outline" {
            outline.place(number(7), number(8), number(9));
            let bytes = outline.0.iter().flat_map(|n| n.to_ne_bytes()).collect();
            return Ok(super::web_host::uint8_array(bytes, heap));
        }
        let (width, line) = layout.measure_text(&text, size, weight, italic, &families);
        let width = width + tracking * text.chars().count() as f32;
        let [left, top, right, bottom] = outline.bounds().unwrap_or(if text.trim().is_empty() { [0.0; 4] } else { [0.0, -line.ascent, width, line.descent] });
        Ok(Value::String(JsStr::from(format!("{width},{},{},{left},{top},{right},{bottom}", line.ascent, line.descent))))
    }

    pub(super) fn call(&self, binding: u32, this: &Value, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let Value::Object(object) = this else {
            return Err(type_error("Illegal invocation"));
        };
        let object = *object;
        if object == self.document {
            return self.document_call(binding, args, heap);
        }
        if let Some(owner) = self.styles.borrow().get(&object).copied() {
            return self.style_call(owner, binding, args);
        }
        if let Some(owner) = self.class_lists.borrow().get(&object).copied() {
            return self.class_call(owner, binding, args);
        }
        let id = self
            .nodes
            .borrow()
            .get(&object)
            .copied()
            .ok_or_else(|| type_error("Illegal invocation"))?;
        self.node_call(id, binding, args, heap)
    }

    fn document_call(&self, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let root_id = self.root.borrow().id();
        match binding {
            // A document has no owner document, parent or siblings.
            OWNER_DOCUMENT | PARENT_NODE | PARENT_ELEMENT | NEXT_SIBLING | PREVIOUS_SIBLING | DATA_GET | SHADOW | UP => Ok(Value::Null),
            NODE_TYPE => Ok(Value::Int(9)),
            NODE_NAME => Ok(Value::String(JsStr::from("#document".to_string()))),
            IS_CONNECTED => Ok(Value::Bool(true)),
            NODE_AT => {
                let coordinate = |i: usize| match args.get(i) {
                    Some(Value::Int(n)) => *n as f32,
                    Some(Value::Number(n)) => *n as f32,
                    _ => 0.0,
                };
                let node = self.layout.as_ref().and_then(|layout| layout.hit_test((coordinate(0), coordinate(1))));
                Ok(self.wrap(node, heap))
            }
            SHOW_MEDIA => {
                let number = |i: usize| match args.get(i) {
                    Some(Value::Int(n)) => f64::from(*n),
                    Some(Value::Number(n)) => *n,
                    _ => 0.0,
                };
                crate::media::show(number(0) as usize, number(1) as u64, number(2) as f32, number(3) as f32);
                if let Some(layout) = &self.layout {
                    layout.mark_dirty();
                }
                Ok(Value::Undefined)
            }
            WRAP_NODE => {
                let node = match args.first() {
                    Some(Value::Int(n)) if *n >= 0 => Some(*n as usize),
                    _ => None,
                };
                // An event may come after the page dropped its node.
                let node = node.filter(|&id| self.with_forest(|forest| forest.get_ref(id).is_some()));
                Ok(self.wrap(node, heap))
            }
            GET_BY_ID => {
                let id = string_argument(args, 0)?;
                // An empty id attribute does not give an element an ID.
                let node = if id.is_empty() { None } else { find_id(&self.root.borrow(), &id).map(Node::id) };
                Ok(self.wrap(node, heap))
            }
            TREE_VERSION => Ok(Value::Number(self.tree_version.get() as f64)),
            EDIT_SHEET => {
                use crate::rendering::SheetEdit;
                let owner = self.node_argument(args, 0)?;
                let number = |index: usize| match args.get(index) {
                    Some(Value::Int(n)) if *n >= 0 => *n as usize,
                    Some(Value::Number(n)) => *n as usize,
                    _ => 0,
                };
                let text = args.get(3).map(|text| text.to_string()).unwrap_or_default();
                let edit = match number(1) {
                    0 => SheetEdit::Insert(number(2), &text),
                    1 => SheetEdit::Delete(number(2)),
                    _ => SheetEdit::Replace(number(2), &text),
                };
                Ok(Value::Bool(self.layout.as_ref().is_some_and(|layout| layout.edit_sheet(owner, edit))))
            }
            FONTS => {
                let Some(layout) = &self.layout else { return Ok(Value::Undefined) };
                let number = |index: usize| match args.get(index) {
                    Some(Value::Int(n)) => *n as f32,
                    Some(Value::Number(n)) => *n as f32,
                    _ => 0.0,
                };
                let flag = |index: usize| matches!(args.get(index), Some(Value::Bool(true)));
                let text = |out: String| Ok(Value::String(JsStr::from(out)));
                let fonts = &layout.fonts;
                match string_argument(args, 0)?.as_str() {
                    "list" => {
                        layout.sync_fonts();
                        text(fonts.json())
                    }
                    "busy" => {
                        layout.ensure_layout();
                        Ok(Value::Bool(fonts.is_loading()))
                    }
                    "add" => {
                        let data = super::web_host::bytes_of(args.get(2), heap);
                        Ok(Value::Int(fonts.add(&string_argument(args, 1)?, data) as i32))
                    }
                    "need" => {
                        fonts.need(number(1) as u32);
                        Ok(Value::Undefined)
                    }
                    "attach" => {
                        if fonts.attach(number(1) as u32, flag(2)) {
                            layout.fonts_changed();
                        }
                        Ok(Value::Undefined)
                    }
                    "match" => text(fonts.matching(&string_argument(args, 1)?, number(2) as u16, flag(3), &string_argument(args, 4)?)),
                    _ => {
                        let (width, line) = layout.measure_text(&string_argument(args, 1)?, number(2), number(3) as u16, flag(4), &string_argument(args, 5)?);
                        text(format!("{width},{},{}", line.ascent, line.descent))
                    }
                }
            }
            ATTR_VERSION => Ok(Value::Number(self.attr_version.get() as f64)),
            SET_STATE => {
                let node = |index: usize| match args.get(index) {
                    Some(Value::Number(n)) if *n > 0.0 => Some(*n as usize),
                    Some(Value::Int(n)) if *n > 0 => Some(*n as usize),
                    _ => None,
                };
                let visible = matches!(args.get(3), Some(Value::Bool(true)));
                if let Some(layout) = self.layout.as_ref() {
                    layout.set_interaction(node(0), node(1), node(2), visible);
                }
                Ok(Value::Undefined)
            }
            SCROLL_POS => {
                let number = |index: usize| match args.get(index) {
                    Some(Value::Number(n)) => *n as f32,
                    Some(Value::Int(n)) => *n as f32,
                    _ => 0.0,
                };
                let layout = self.layout.as_ref().ok_or_else(|| type_error("No layout for scrolling"))?;
                let ((x, y), zoom) = (layout.scroll(), layout.zoom());
                match number(0) as i32 {
                    1 => layout.set_scroll(number(1) * zoom, number(2) * zoom),
                    2 => layout.set_scroll(x + number(1) * zoom, y + number(2) * zoom),
                    3 => return Ok(Value::String(JsStr::from(format!("{},{},{}", x / zoom, y / zoom, layout.page_height() / zoom)))),
                    _ => {}
                }
                let (x, y) = layout.scroll();
                Ok(Value::String(JsStr::from(format!("{},{}", x / zoom, y / zoom))))
            }
            CONTAINERS => {
                let ids = self.layout.as_ref().map(|layout| layout.containers()).unwrap_or_default();
                Ok(Value::String(JsStr::from(ids.iter().map(usize::to_string).collect::<Vec<_>>().join(","))))
            }
            CUSTOMS => {
                let ids = if matches!(args.first(), None | Some(Value::Undefined)) {
                    let mut customs = self.customs.borrow_mut();
                    std::mem::take(&mut *customs.get_or_insert_default().borrow_mut())
                } else {
                    let node = self.node_argument(args, 0)?;
                    self.with_forest(|forest| {
                        let mut out = Vec::new();
                        if let Some(node) = forest.get_ref(node) {
                            dom_tree::custom_named(node, &mut out);
                        }
                        out
                    })
                };
                Ok(if ids.is_empty() { Value::Undefined } else { self.list(ids, false, heap) })
            }
            PARSE_CSS => {
                let text = string_argument(args, 0)?;
                Ok(Value::String(JsStr::from(crate::css::rules::rules_json(&crate::rendering::parse_css(&text)))))
            }
            SET_ADOPTED_CSS => {
                let text = string_argument(args, 0)?;
                let scope = if matches!(args.get(1), Some(Value::Object(_))) { Some(self.node_argument(args, 1)?) } else { None };
                let added = self.layout.as_ref().map_or(0, |layout| layout.set_adopted_css(scope, &text));
                Ok(Value::Int(added as i32))
            }
            PARSE_DOCUMENT => {
                let mut document = match args.first() {
                    Some(Value::String(html)) => {
                        let mut parser = crate::html::parser::Parser::new(html.to_string());
                        parser.set_scripting(false);
                        parser.parse().root().cloned().unwrap_or_else(|| element_node(DOCUMENT))
                    }
                    _ => element_node(DOCUMENT),
                };
                // XML has no implied elements: what was parsed is the document's own content.
                if let Some(Value::String(xml)) = args.get(1) {
                    for node in crate::html::parser::Parser::parse_xml(xml.to_string()) {
                        document.add_child(node);
                    }
                }
                self.note_names(&document);
                self.other_documents.set(true);
                Ok(self.create(document, heap))
            }
            SET_OWNER => {
                let node = self.node_argument(args, 0)?;
                let document = self.node_argument(args, 1)?;
                self.set_owner(node, Some(document));
                Ok(Value::Undefined)
            }
            INSERTED => {
                let loads = std::mem::take(&mut *self.loads.borrow_mut());
                if loads.is_empty() {
                    return Ok(Value::Undefined);
                }
                // A script from markup does not run, unless scripts put it there themselves.
                let created = self.created_scripts.borrow();
                let ids: Vec<usize> = loads.iter().filter(|load| !load.script || load.direct || created.contains(&load.node)).map(|load| load.node).collect();
                Ok(if ids.is_empty() { Value::Undefined } else { self.list(ids, false, heap) })
            }
            STARTABLE => {
                let node = self.node_argument(args, 0)?;
                let scripts = self.with_forest(|forest| {
                    let mut out = Vec::new();
                    if let Some(node) = forest.get_ref(node) {
                        dom_tree::descendants(node, &mut Vec::new(), &|n, _| n.is_element("script"), usize::MAX, true, &mut out);
                    }
                    out
                });
                self.created_scripts.borrow_mut().extend(scripts);
                Ok(Value::Undefined)
            }
            CREATE_ELEMENT | CREATE_TEXT | CREATE_COMMENT | CREATE_FRAGMENT => self.create_kind(binding, args, heap),
            BODY => Ok(self.wrap(self.first_tag(root_id, "body"), heap)),
            HEAD => Ok(self.wrap(self.first_tag(root_id, "head"), heap)),
            DOCUMENT_ELEMENT => {
                let element = if self.root_is_document() { self.first_tag(root_id, "html") } else { Some(root_id) };
                Ok(self.wrap(element, heap))
            }
            TITLE_GET => {
                let title = self.first_tag(root_id, "title").map(|id| self.text_of(id)).unwrap_or_default();
                Ok(Value::String(JsStr::from(title.split_whitespace().collect::<Vec<_>>().join(" "))))
            }
            TITLE_SET => {
                let text = string_argument(args, 0)?;
                if let Some(title) = self.first_tag(root_id, "title") {
                    self.with_forest(|forest| forest.get(title).map(|node| node.set_text_content(&text)));
                }
                Ok(Value::Undefined)
            }
            CONTAINS => {
                let other = self.node_argument(args, 0)?;
                Ok(Value::Bool(self.with_forest(|forest| forest.is_connected(other))))
            }
            QUERY_SELECTOR | QUERY_SELECTOR_ALL | BY_TAG | BY_CLASS | EVERY => {
                // The document's own element is a match candidate too.
                let found = self.search(root_id, binding, args, heap, true)?;
                Ok(found)
            }
            // When the tree's root is `<html>` rather than a document node,
            // that element is the document's only child.
            CHILDREN | CHILD_NODES if !self.root_is_document() => Ok(self.list(vec![root_id], binding == CHILDREN, heap)),
            FIRST_CHILD | LAST_CHILD | FIRST_ELEMENT | LAST_ELEMENT if !self.root_is_document() => {
                Ok(self.wrap(Some(root_id), heap))
            }
            // Node and ParentNode members; Element-only ones do not apply.
            APPEND_CHILD | REMOVE_CHILD | INSERT_BEFORE | REPLACE_CHILD | HAS_CHILD_NODES | APPEND | PREPEND
            | CHILDREN | CHILD_NODES | FIRST_CHILD | LAST_CHILD | FIRST_ELEMENT | LAST_ELEMENT | ELEMENT_COUNT
            | CLONE_NODE | TEXT_GET => self.node_call(root_id, binding, args, heap),
            _ => Err(type_error("Illegal invocation")),
        }
    }

    fn create_kind(&self, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let node = match binding {
            CREATE_TEXT => Node::new(NodeType::Text(string_argument(args, 0)?)),
            CREATE_COMMENT => Node::new(NodeType::Comment(string_argument(args, 0)?)),
            CREATE_FRAGMENT => element_node(FRAGMENT),
            _ => {
                let tag = string_argument(args, 0)?.to_ascii_lowercase();
                if !valid_element_name(&tag) {
                    return Err(dom_exception(heap, "InvalidCharacterError", "Invalid tag name", 5));
                }
                let node = element_node(&tag);
                if tag == "script" {
                    self.created_scripts.borrow_mut().push(node.id());
                }
                node
            }
        };
        Ok(self.create(node, heap))
    }

    /// The document besides the page's that node `id` belongs to.
    fn other_owner(&self, id: usize) -> Option<usize> {
        if !self.other_documents.get() {
            return None;
        }
        self.with_forest(|forest| {
            let root = forest.root_of(id)?;
            if root != forest.root.id() && forest.get_ref(root)?.is_element(DOCUMENT) {
                return Some(root);
            }
            self.owners.borrow().get(&root).copied()
        })
    }

    /// Records which document the detached node `id` belongs to; the page's needs no record.
    fn set_owner(&self, id: usize, document: Option<usize>) {
        match document.filter(|document| *document != self.root.borrow().id() && *document != id) {
            Some(document) => self.owners.borrow_mut().insert(id, document),
            None => self.owners.borrow_mut().remove(&id),
        };
    }

    /// Takes `id` out of its parent; it still belongs to the same document.
    fn take_out(&self, id: usize) {
        let owner = self.other_owner(id);
        self.with_forest(|forest| forest.remove(id));
        if owner.is_some() {
            self.set_owner(id, owner);
        }
    }

    /// Members only a document has, on one that scripts made.
    fn other_document_call(&self, id: usize, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        match binding {
            CREATE_ELEMENT | CREATE_TEXT | CREATE_COMMENT | CREATE_FRAGMENT => {
                let made = self.create_kind(binding, args, heap)?;
                let node = self.node_argument(std::slice::from_ref(&made), 0)?;
                self.set_owner(node, Some(id));
                Ok(made)
            }
            BODY => Ok(self.wrap(self.first_tag(id, "body"), heap)),
            HEAD => Ok(self.wrap(self.first_tag(id, "head"), heap)),
            DOCUMENT_ELEMENT => self.node_call(id, FIRST_ELEMENT, args, heap),
            TITLE_GET => {
                let title = self.first_tag(id, "title").map(|id| self.text_of(id)).unwrap_or_default();
                Ok(Value::String(JsStr::from(title.split_whitespace().collect::<Vec<_>>().join(" "))))
            }
            TITLE_SET => {
                let title = match (self.first_tag(id, "title"), self.first_tag(id, "head")) {
                    (Some(title), _) => title,
                    (None, Some(head)) => {
                        let node = element_node("title");
                        let title = node.id();
                        self.with_forest(|forest| forest.detach(node));
                        self.move_node(head, title, None, heap)?;
                        title
                    }
                    _ => return Ok(Value::Undefined),
                };
                self.node_call(title, TEXT_SET, args, heap)
            }
            _ => Err(type_error("Illegal invocation")),
        }
    }

    fn create(&self, node: Node, heap: &mut Heap) -> Value {
        let id = node.id();
        self.with_forest(|forest| forest.detach(node));
        self.wrapper(id, heap)
    }

    fn first_tag(&self, root: usize, tag: &str) -> Option<usize> {
        let mut out = Vec::new();
        self.with_forest(|forest| {
            let node = forest.get_ref(root)?;
            if node.is_element(tag) {
                return Some(root);
            }
            dom_tree::descendants(node, &mut Vec::new(), &|n, _| n.is_element(tag), 1, false, &mut out);
            out.first().copied()
        })
    }

    fn text_of(&self, id: usize) -> String {
        self.with_forest(|forest| {
            let mut text = String::new();
            if let Some(node) = forest.get_ref(id) {
                dom_tree::text_content(node, &mut text);
            }
            text
        })
    }

    /// `querySelector(All)`, `getElementsBy*` below `scope`.
    fn search(&self, scope: usize, binding: u32, args: &[Value], heap: &mut Heap, include_scope: bool) -> Result<Value, Value> {
        let query = string_argument(args, 0)?;
        let first_only = binding == QUERY_SELECTOR;
        let selectors = match binding {
            QUERY_SELECTOR | QUERY_SELECTOR_ALL => Some(dom_tree::parse_selectors(&query).ok_or_else(|| {
                dom_exception(heap, "SyntaxError", &format!("'{query}' is not a valid selector"), 12)
            })?),
            _ => None,
        };
        let tag = query.to_ascii_lowercase();
        let classes: Vec<String> = query.split_whitespace().map(str::to_string).collect();
        let keep = |node: &Node, ancestors: &[&Node]| match binding {
            BY_TAG | EVERY => tag == "*" || node.is_element(&tag),
            BY_CLASS => {
                let have = node.get_attribute("class").unwrap_or("");
                !classes.is_empty() && classes.iter().all(|c| have.split_whitespace().any(|h| h == c))
            }
            _ => selectors.as_deref().is_some_and(|s| dom_tree::matches_any(node, ancestors, s)),
        };
        let limit = if first_only { 1 } else { usize::MAX };
        let ids = self.with_forest(|forest| {
            let mut out = Vec::new();
            let Some(node) = forest.get_ref(scope) else { return out };
            let mut ancestors = forest.tree_ancestors(scope);
            if include_scope && keep(node, &ancestors) {
                out.push(scope);
            }
            dom_tree::descendants(node, &mut ancestors, &keep, limit.saturating_sub(out.len()).max(usize::from(out.is_empty())), binding == EVERY, &mut out);
            out.truncate(limit);
            out
        });
        if first_only {
            Ok(self.wrap(ids.first().copied(), heap))
        } else {
            Ok(self.list(ids, matches!(binding, BY_TAG | BY_CLASS), heap))
        }
    }

    fn node_call(&self, id: usize, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        match binding {
            NODE_ID => Ok(Value::Int(id as i32)),
            GET_ATTRIBUTE | HAS_ATTRIBUTE | SET_ATTRIBUTE | REMOVE_ATTRIBUTE => self.attribute_call(id, binding, args, heap),
            ATTRIBUTE_NAMES => self.attribute_names(id, heap),
            INSERT_TEXT => self.insert_adjacent(id, args, heap, false),
            INSERT_HTML => self.insert_adjacent(id, args, heap, true),
            APPEND_CHILD => {
                let child = self.node_argument(args, 0)?;
                self.move_node(id, child, None, heap)?;
                Ok(args[0].clone())
            }
            INSERT_BEFORE => {
                let child = self.node_argument(args, 0)?;
                let before = match args.get(1) {
                    None | Some(Value::Null | Value::Undefined) => None,
                    Some(_) => Some(self.node_argument(args, 1)?),
                };
                self.move_node(id, child, before, heap)?;
                Ok(args[0].clone())
            }
            REPLACE_CHILD => {
                let new = self.node_argument(args, 0)?;
                let old = self.node_argument(args, 1)?;
                self.move_node(id, new, Some(old), heap)?;
                self.take_out(old);
                Ok(args[1].clone())
            }
            REMOVE_CHILD => {
                let child = self.node_argument(args, 0)?;
                let is_child = self.with_forest(|forest| forest.parent_of(child).is_some_and(|(parent, _)| parent == id));
                if !is_child {
                    return Err(dom_exception(heap, "NotFoundError", "The node is not a child of this node", 8));
                }
                self.take_out(child);
                Ok(args[0].clone())
            }
            REMOVE => {
                if self.with_forest(|forest| forest.parent_of(id).is_some()) {
                    self.take_out(id);
                }
                Ok(Value::Undefined)
            }
            APPEND | PREPEND => {
                let first = if binding == PREPEND {
                    self.with_forest(|forest| forest.get_ref(id).and_then(|n| dom_tree::light(n).first().map(Node::id)))
                } else {
                    None
                };
                for value in args {
                    let child = self.node_or_text(value)?;
                    self.move_node(id, child, first, heap)?;
                }
                Ok(Value::Undefined)
            }
            CONTAINS => {
                let other = match args.first() {
                    Some(Value::Object(_)) => self.node_argument(args, 0)?,
                    _ => return Ok(Value::Bool(false)),
                };
                Ok(Value::Bool(self.with_forest(|forest| {
                    // A shadow tree is no part of its host's tree.
                    id == other || forest.tree_ancestors(other).iter().any(|node| node.id() == id)
                })))
            }
            CLONE_NODE => {
                let deep = args.first().is_some_and(truthy);
                let owner = self.other_owner(id);
                let copy = self.with_forest(|forest| forest.get_ref(id).map(|node| dom_tree::clone_node(node, deep)));
                let Some(copy) = copy else { return Ok(Value::Null) };
                if deep {
                    self.with_forest(|forest| {
                        if let Some(node) = forest.get_ref(id) {
                            copied_scripts(node, &copy, &mut self.created_scripts.borrow_mut());
                        }
                    });
                }
                if copy.is_element(DOCUMENT) {
                    self.other_documents.set(true);
                } else if owner.is_some() {
                    self.set_owner(copy.id(), owner);
                }
                Ok(self.create(copy, heap))
            }
            QUERY_SELECTOR | QUERY_SELECTOR_ALL | BY_TAG | BY_CLASS | EVERY => self.search(id, binding, args, heap, false),
            MATCHES | CLOSEST => {
                let query = string_argument(args, 0)?;
                let selectors = dom_tree::parse_selectors(&query)
                    .ok_or_else(|| dom_exception(heap, "SyntaxError", &format!("'{query}' is not a valid selector"), 12))?;
                let found = self.with_forest(|forest| {
                    let ancestors = forest.tree_ancestors(id);
                    let node = forest.get_ref(id)?;
                    if dom_tree::matches_any(node, &ancestors, &selectors) {
                        return Some(id);
                    }
                    if binding == MATCHES {
                        return None;
                    }
                    (0..ancestors.len()).rev().filter(|i| !dom_tree::is_shadow(ancestors[*i])).find_map(|i| {
                        dom_tree::matches_any(ancestors[i], &ancestors[..i], &selectors).then(|| ancestors[i].id())
                    })
                });
                if binding == MATCHES {
                    Ok(Value::Bool(found.is_some()))
                } else {
                    Ok(self.wrap(found, heap))
                }
            }
            GET_BY_ID => {
                let wanted = string_argument(args, 0)?;
                let found = self.with_forest(|forest| if wanted.is_empty() { None } else { find_id(forest.get_ref(id)?, &wanted).map(Node::id) });
                Ok(self.wrap(found, heap))
            }
            CREATE_ELEMENT | CREATE_TEXT | CREATE_COMMENT | CREATE_FRAGMENT | BODY | HEAD | DOCUMENT_ELEMENT | TITLE_GET | TITLE_SET => {
                self.other_document_call(id, binding, args, heap)
            }
            HAS_CHILD_NODES => Ok(Value::Bool(self.with_forest(|forest| forest.get_ref(id).is_some_and(|n| !dom_tree::light(n).is_empty())))),
            NOTHING => Ok(Value::Undefined),
            DECLARED => {
                let property = string_argument(args, 0)?;
                Ok(match self.layout.as_ref().and_then(|layout| layout.resolved_text(id, &property)) {
                    Some(text) => Value::String(JsStr::from(text)),
                    None => Value::Undefined,
                })
            }
            FAULTS | VALIDATION_MESSAGE => {
                let verdict = self.with_forest(|forest| forest.get_ref(id).map(|node| crate::forms::verdict(node, &forest.ancestors(id))));
                let Some(verdict) = verdict else { return Ok(Value::Undefined) };
                Ok(if binding == FAULTS {
                    Value::Int(verdict.faults as i32 | if verdict.candidate { 65536 } else { 0 })
                } else {
                    Value::String(JsStr::from(verdict.message))
                })
            }
            SET_MESSAGE => {
                if let Some(layout) = &self.layout
                    && layout.set_message(id, &string_argument(args, 0)?)
                {
                    layout.mark_dirty();
                }
                Ok(Value::Undefined)
            }
            ANIMATE => {
                use crate::rendering::animation::{Direction, Timing};
                let number = |i: usize| match args.get(i) {
                    Some(Value::Int(n)) => f64::from(*n),
                    Some(Value::Number(n)) if !n.is_nan() => *n,
                    _ => 0.0,
                };
                let Some(layout) = &self.layout else { return Ok(Value::Undefined) };
                let key = number(0) as u32;
                if args.len() < 2 {
                    layout.stop_animating(id, key);
                    return Ok(Value::Undefined);
                }
                let timing = Timing {
                    delay: number(2),
                    duration: number(3),
                    count: number(4),
                    start: number(5),
                    direction: [Direction::Normal, Direction::Reverse, Direction::Alternate, Direction::AlternateReverse][number(6) as usize % 4],
                    fill: [(false, false), (false, true), (true, false), (true, true)][number(7) as usize % 4],
                    current: number(8),
                    rate: number(9),
                };
                layout.animate(id, key, &string_argument(args, 1)?, timing);
                Ok(Value::Undefined)
            }
            INNER_TEXT_GET => {
                let shown = self.layout.as_ref().and_then(|layout| layout.inner_text(id));
                Ok(Value::String(JsStr::from(shown.unwrap_or_else(|| self.text_of(id)))))
            }
            SET_FORM_VALUE => {
                let mut entries = Vec::new();
                for pair in args.chunks_exact(2) {
                    let name = if matches!(pair[0], Value::Null) { None } else { Some(string_value(&pair[0])?) };
                    entries.push((name, string_value(&pair[1])?));
                }
                if let Some(layout) = &self.layout {
                    layout.set_internals(id, |id| crate::forms::set_entries(id, entries));
                }
                Ok(Value::Undefined)
            }
            SET_STATES => {
                let states = string_argument(args, 0)?.lines().map(str::to_string).collect();
                if let Some(layout) = &self.layout {
                    layout.set_internals(id, |id| crate::forms::set_states(id, states));
                    layout.mark_dirty();
                }
                Ok(Value::Undefined)
            }
            TYPED_GET => Ok(Value::String(JsStr::from(self.attribute(id, "value").unwrap_or_default()))),
            TYPED_SET => {
                let value = string_argument(args, 0)?.replace(['\n', '\r'], "");
                self.keep_default(id);
                self.set_attribute(id, "value", Some(value));
                Ok(Value::Undefined)
            }
            IMAGE_SIZE => {
                let Some(layout) = self.layout.as_ref() else { return Ok(Value::Null) };
                let Some((width, height)) = self.loaded_image(id, |image| (image.width, image.height)) else { return Ok(Value::Null) };
                let object = heap.alloc_object();
                heap.set_prop(object, "width", Value::Number(f64::from(width)));
                heap.set_prop(object, "height", Value::Number(f64::from(height)));
                Ok(Value::Object(object))
            }
            HAS_BOX => Ok(Value::Bool(self.box_of(id).is_some())),
            OFFSET_PARENT => Ok(self.wrap(self.offset_parent(id), heap)),
            OFFSET_LEFT..=SCROLL_HEIGHT if binding != OFFSET_PARENT => Ok(Value::Number(f64::from(self.measure(id, binding)))),
            EDGES => {
                let edges = self.layout.as_ref().map(|layout| layout.edges(id).map(|v| v / layout.zoom())).unwrap_or_default();
                Ok(Value::String(JsStr::from(edges.map(|v| v.to_string()).join(","))))
            }
            SCROLL_BOX => {
                let Some((layout, container)) = self.layout.as_ref().and_then(|layout| Some((layout, layout.container(id)?))) else { return Ok(Value::Null) };
                let zoom = layout.zoom();
                let (content, height) = (container.content_height / zoom, container.height / zoom);
                let to = match args.first() {
                    Some(Value::Number(n)) => Some(*n as f32),
                    Some(Value::Int(n)) => Some(*n as f32),
                    _ => None,
                };
                if let Some(y) = to {
                    layout.set_container_scroll(id, y.clamp(0.0, (content - height).max(0.0)));
                }
                Ok(Value::String(JsStr::from(format!("{},{content},{height}", layout.container_scroll(id)))))
            }
            RECT => {
                // Relative to the viewport, in CSS pixels.
                let place = |layout: &Rc<crate::rendering::LayoutService>| {
                    let [x, y, width, height] = self.box_of(id)?;
                    let ((left, top), zoom) = (layout.scroll(), layout.zoom());
                    Some([(x - left) / zoom, (y - top) / zoom, width / zoom, height / zoom])
                };
                let [x, y, width, height] = self.layout.as_ref().and_then(place).unwrap_or([0.0; 4]);
                let rect = heap.alloc_object();
                let values = [
                    ("x", x), ("y", y), ("top", y), ("left", x),
                    ("right", x + width), ("bottom", y + height), ("width", width), ("height", height),
                ];
                for (key, value) in values {
                    heap.set_prop(rect, key, Value::Number(f64::from(value)));
                }
                Ok(Value::Object(rect))
            }
            _ => self.node_accessor(id, binding, args, heap),
        }
    }

    /// The box of an element in page pixels, if the layout has one for it or for what is in it.
    fn box_of(&self, id: usize) -> Option<[f32; 4]> {
        let layout = self.layout.as_ref()?;
        layout.element_box(id).or_else(|| self.with_forest(|forest| forest.get_ref(id).and_then(|node| layout.node_box(node))))
    }

    /// The `<html>` element.
    fn html(&self) -> Option<usize> {
        let root = self.root.borrow().id();
        if self.root_is_document() { self.first_tag(root, "html") } else { Some(root) }
    }

    fn body(&self) -> Option<usize> {
        let root = self.root.borrow().id();
        self.first_tag(root, "body")
    }

    fn offset_parent(&self, id: usize) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let position = |id: usize| layout.resolved_text(id, "position");
        let body = self.body();
        self.box_of(id)?;
        if Some(id) == body || Some(id) == self.html() || position(id).as_deref() == Some("fixed") {
            return None;
        }
        let mut at = id;
        loop {
            // Out of a shadow tree the way goes on at its host.
            let up = self.with_forest(|forest| {
                let (parent, _) = forest.parent_of(at)?;
                let parent = if forest.get_ref(parent).is_some_and(dom_tree::is_shadow) { forest.parent_of(parent)?.0 } else { parent };
                forest.get_ref(parent).is_some_and(|node| matches!(node.node_type(), NodeType::Element { .. }) && !node.is_element(DOCUMENT)).then_some(parent)
            });
            match up {
                Some(up) if Some(up) != body => {
                    if position(up).is_some_and(|position| position != "static") {
                        return Some(up);
                    }
                    at = up;
                }
                _ => return body,
            }
        }
    }

    /// What `offsetWidth` and its like report, in whole CSS pixels.
    fn measure(&self, id: usize, binding: u32) -> f32 {
        let Some(layout) = self.layout.as_ref() else { return 0.0 };
        let zoom = layout.zoom();
        let whole = |v: f32| (v / zoom + 0.5).floor() + 0.0;
        let [x, y, width, height] = self.box_of(id).unwrap_or_default();
        // Border top, right, bottom and left.
        let edges = || layout.edges(id);
        let root = matches!(binding, CLIENT_WIDTH | CLIENT_HEIGHT | SCROLL_WIDTH | SCROLL_HEIGHT) && Some(id) == self.html();
        let view = layout.viewport();
        match binding {
            OFFSET_LEFT | OFFSET_TOP => {
                let own = if binding == OFFSET_LEFT { x } else { y };
                let body = self.body();
                // The body counts from the start of the page.
                let Some(parent) = self.offset_parent(id).filter(|parent| Some(*parent) != body) else { return whole(own) };
                let [px, py, ..] = self.box_of(parent).unwrap_or_default();
                let edges = layout.edges(parent);
                whole(if binding == OFFSET_LEFT { own - px - edges[3] } else { own - py - edges[0] })
            }
            OFFSET_WIDTH => whole(width),
            OFFSET_HEIGHT => whole(height),
            CLIENT_LEFT => whole(edges()[3]),
            CLIENT_TOP => whole(edges()[0]),
            CLIENT_WIDTH | SCROLL_WIDTH if root => whole(view.0 as f32),
            CLIENT_HEIGHT if root => whole(view.1 as f32),
            SCROLL_HEIGHT if root => whole(layout.page_height()).max(whole(view.1 as f32)),
            CLIENT_WIDTH => { let edges = edges(); whole(width - edges[3] - edges[1]).max(0.0) }
            CLIENT_HEIGHT => { let edges = edges(); whole(height - edges[0] - edges[2]).max(0.0) }
            SCROLL_HEIGHT if let Some(container) = layout.container(id) => whole(container.content_height).max(self.measure(id, CLIENT_HEIGHT)),
            _ => {
                let reach = self.with_forest(|forest| forest.get_ref(id).map(|node| layout.reach(node))).unwrap_or_default();
                // Counted from inside the border.
                if binding == SCROLL_WIDTH {
                    whole(reach.0 - x - edges()[3]).max(self.measure(id, CLIENT_WIDTH))
                } else {
                    whole(reach.1 - y - edges()[0]).max(self.measure(id, CLIENT_HEIGHT))
                }
            }
        }
    }

    fn move_node(&self, parent: usize, child: usize, before: Option<usize>, heap: &mut Heap) -> Result<(), Value> {
        self.with_forest(|forest| forest.insert(parent, child, before))
            .map_err(|name| dom_exception(heap, name, "The node cannot be inserted here", if name == "NotFoundError" { 8 } else { 3 }))?;
        // It belongs to the document of its new place now.
        if self.other_documents.get() {
            self.set_owner(child, None);
        }
        Ok(())
    }

    /// Setting a textarea's value does not change its child nodes in a browser. When the textarea
    /// has one text child, its data is replaced in place so the node keeps its identity (a template
    /// binding on that text stays attached); otherwise the value replaces the children.
    fn set_textarea_value(&self, id: usize, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let text = string_argument(args, 0)?;
        let single_text = self.with_forest(|forest| {
            forest.get_ref(id).is_some_and(|node| matches!(node.children(), [child] if matches!(child.node_type(), NodeType::Text(_))))
        });
        if single_text {
            self.with_forest(|forest| {
                if let Some(child) = forest.get(id).and_then(|node| node.children_mut().first_mut())
                    && let NodeType::Text(value) = child.node_type_mut()
                {
                    value.clear();
                    value.push_str(&text);
                }
            });
            return Ok(Value::Undefined);
        }
        self.node_accessor(id, TEXT_SET, args, heap)
    }

    fn node_accessor(&self, id: usize, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let root_id = self.root.borrow().id();
        match binding {
            TEXT_GET => {
                let is_comment = self.with_forest(|f| f.get_ref(id).is_some_and(|n| matches!(n.node_type(), NodeType::Comment(_))));
                if is_comment {
                    return self.node_accessor(id, DATA_GET, args, heap);
                }
                Ok(Value::String(JsStr::from(self.text_of(id))))
            }
            TEXT_SET => {
                // textContent and innerHTML are nullable strings: null means the empty string.
                let text = nullable_string_argument(args, 0)?;
                self.with_forest(|forest| {
                    let Some(node) = forest.get(id) else { return };
                    if let NodeType::Text(value) | NodeType::Comment(value) = node.node_type_mut() {
                        value.clear();
                        value.push_str(&text);
                        return;
                    }
                    let replacement = if text.is_empty() { Vec::new() } else { vec![Node::new(NodeType::Text(text))] };
                    forest.replace_children(id, replacement);
                });
                Ok(Value::Undefined)
            }
            HTML_GET | OUTER_HTML => Ok(Value::String(JsStr::from(self.with_forest(|forest| {
                let mut out = String::new();
                if let Some(node) = forest.get_ref(id) {
                    if binding == OUTER_HTML {
                        dom_tree::serialize(node, &mut out);
                    } else {
                        dom_tree::serialize_children(node, &mut out);
                    }
                }
                out
            })))),
            HTML_SET => {
                let html = nullable_string_argument(args, 0)?;
                let children = self.with_forest(|forest| dom_tree::parse_inside(forest, id, &html));
                children.iter().for_each(|node| self.note_names(node));
                self.with_forest(|forest| {
                    if forest.get_ref(id).is_some_and(|node| matches!(node.node_type(), NodeType::Element { .. })) {
                        forest.replace_children(id, children);
                    }
                });
                Ok(Value::Undefined)
            }
            TAG_NAME | NODE_NAME => Ok(self.with_forest(|forest| match forest.get_ref(id).map(Node::node_type) {
                Some(NodeType::Element { tag_name, .. }) if tag_name == FRAGMENT => Value::String(FRAGMENT.into()),
                Some(NodeType::Element { tag_name, .. }) if tag_name == DOCUMENT => Value::String(DOCUMENT.into()),
                Some(NodeType::Element { tag_name, .. }) if binding == NODE_NAME && tag_name == SHADOW_ROOT_TAG => Value::String("#document-fragment".into()),
                Some(NodeType::Element { tag_name, .. }) => Value::String(JsStr::from(tag_name.to_ascii_uppercase())),
                Some(NodeType::Text(_)) if binding == NODE_NAME => Value::String("#text".into()),
                Some(NodeType::Comment(_)) if binding == NODE_NAME => Value::String("#comment".into()),
                _ => Value::Undefined,
            })),
            NODE_TYPE => Ok(Value::Int(self.with_forest(|forest| match forest.get_ref(id) {
                Some(node) if dom_tree::is_fragment(node) || dom_tree::is_shadow(node) => 11,
                Some(node) if node.is_element(DOCUMENT) => 9,
                Some(node) => match node.node_type() {
                    NodeType::Element { .. } => 1,
                    NodeType::Text(_) => 3,
                    NodeType::Comment(_) => 8,
                },
                None => 0,
            }))),
            PARENT_NODE | PARENT_ELEMENT => {
                if id == root_id {
                    let parent = binding == PARENT_NODE && !self.root_is_document();
                    return Ok(if parent { Value::Object(self.document) } else { Value::Null });
                }
                let parent = self.with_forest(|forest| {
                    if forest.get_ref(id).is_some_and(dom_tree::is_shadow) {
                        return None;
                    }
                    let (parent, _) = forest.parent_of(id)?;
                    let element = |node: &Node| !dom_tree::is_shadow(node) && !dom_tree::is_fragment(node) && !node.is_element(DOCUMENT);
                    (binding == PARENT_NODE || forest.get_ref(parent).is_some_and(element)).then_some(parent)
                });
                Ok(self.wrap(parent, heap))
            }
            UP => {
                let parent = self.with_forest(|forest| {
                    let (parent, _) = forest.parent_of(id)?;
                    if forest.get_ref(parent).is_some_and(dom_tree::is_shadow) { forest.parent_of(parent).map(|(host, _)| host) } else { Some(parent) }
                });
                Ok(self.wrap(parent, heap))
            }
            SHADOW => {
                let root = self.with_forest(|forest| forest.get_ref(id)?.children().first().filter(|child| dom_tree::is_shadow(child)).map(Node::id));
                Ok(self.wrap(root, heap))
            }
            CHILDREN | CHILD_NODES => {
                // The array is kept until the tree changes, so reading children in a loop allocates nothing.
                let version = self.tree_version.get();
                let key = (id, binding == CHILD_NODES);
                if let Some((at, value)) = self.child_lists.borrow().get(&key)
                    && *at == version
                {
                    return Ok(value.clone());
                }
                let ids = self.with_forest(|forest| {
                    forest
                        .get_ref(id)
                        .map(|node| {
                            dom_tree::light(node)
                                .iter()
                                .filter(|c| binding == CHILD_NODES || matches!(c.node_type(), NodeType::Element { .. }))
                                .map(Node::id)
                                .collect()
                        })
                        .unwrap_or_default()
                });
                let value = self.list(ids, binding == CHILDREN, heap);
                self.child_lists.borrow_mut().insert(key, (version, value.clone()));
                Ok(value)
            }
            FIRST_CHILD | LAST_CHILD | FIRST_ELEMENT | LAST_ELEMENT => {
                let found = self.with_forest(|forest| {
                    let children = dom_tree::light(forest.get_ref(id)?);
                    let wanted = |c: &&Node| matches!(binding, FIRST_CHILD | LAST_CHILD) || matches!(c.node_type(), NodeType::Element { .. });
                    if matches!(binding, FIRST_CHILD | FIRST_ELEMENT) {
                        children.iter().find(wanted).map(Node::id)
                    } else {
                        children.iter().rev().find(wanted).map(Node::id)
                    }
                });
                Ok(self.wrap(found, heap))
            }
            NEXT_SIBLING | PREVIOUS_SIBLING | NEXT_ELEMENT | PREVIOUS_ELEMENT => {
                let found = self.with_forest(|forest| {
                    let (parent, index) = forest.parent_of(id)?;
                    let siblings = forest.get_ref(parent)?.children();
                    if dom_tree::is_shadow(&siblings[index]) {
                        return None;
                    }
                    let elements_only = matches!(binding, NEXT_ELEMENT | PREVIOUS_ELEMENT);
                    let ok = |c: &&Node| !elements_only || matches!(c.node_type(), NodeType::Element { .. });
                    if matches!(binding, NEXT_SIBLING | NEXT_ELEMENT) {
                        siblings[index + 1..].iter().find(ok).map(Node::id)
                    } else {
                        siblings[..index].iter().rev().filter(|c| !dom_tree::is_shadow(c)).find(ok).map(Node::id)
                    }
                });
                Ok(self.wrap(found, heap))
            }
            ELEMENT_COUNT => Ok(Value::Int(self.with_forest(|forest| {
                forest.get_ref(id).map_or(0, |n| dom_tree::light(n).iter().filter(|c| matches!(c.node_type(), NodeType::Element { .. })).count() as i32)
            }))),
            STYLE => Ok(self.companion(id, heap, &self.style_of, &self.styles, self.style_proto)),
            CLASS_LIST_SET | STYLE_TEXT_SET => {
                let text = string_argument(args, 0)?;
                self.set_attribute(id, if binding == CLASS_LIST_SET { "class" } else { "style" }, Some(text));
                Ok(Value::Undefined)
            }
            CLASS_LIST => Ok(self.companion(id, heap, &self.class_list_of, &self.class_lists, self.class_proto)),
            DATA_GET => Ok(self.with_forest(|forest| match forest.get_ref(id).map(Node::node_type) {
                Some(NodeType::Text(text) | NodeType::Comment(text)) => Value::String(JsStr::from(text.clone())),
                _ => Value::Null,
            })),
            DATA_SET => {
                let text = string_argument(args, 0)?;
                self.with_forest(|forest| {
                    if let Some(node) = forest.get(id)
                        && let NodeType::Text(value) | NodeType::Comment(value) = node.node_type_mut()
                    {
                        value.clear();
                        value.push_str(&text);
                    }
                });
                Ok(Value::Undefined)
            }
            OWNER_DOCUMENT => Ok(match self.other_owner(id) {
                Some(document) if document == id => Value::Null,
                Some(document) => self.wrapper(document, heap),
                None => Value::Object(self.document),
            }),
            IS_CONNECTED => Ok(Value::Bool(self.with_forest(|forest| forest.is_connected(id)))),
            b if (REFLECT_GET..REFLECT_GET + REFLECTED.len() as u32).contains(&b) => {
                let attribute = REFLECTED[(b - REFLECT_GET) as usize].1;
                // A textarea's value is its text, which is what layout paints.
                if attribute == "value" && self.is_textarea(id) {
                    return Ok(Value::String(JsStr::from(self.text_of(id))));
                }
                if attribute == "value"
                    && let Some(value) = self.with_forest(|forest| forest.get_ref(id).filter(|node| node.is_element("input")).map(crate::forms::input_value))
                {
                    return Ok(Value::String(JsStr::from(value)));
                }
                let value = self.attribute(id, attribute);
                // URL-valued attributes reflect as absolute URLs.
                if matches!(attribute, "src" | "href" | "action")
                    && let Some(value) = &value
                    && let Ok(url) = crate::url::Url::parse_with_base(value, self.base.as_ref())
                {
                    return Ok(Value::String(JsStr::from(url.to_string())));
                }
                Ok(Value::String(JsStr::from(value.unwrap_or_default())))
            }
            b if (REFLECT_SET..REFLECT_SET + REFLECTED.len() as u32).contains(&b) => {
                let attribute = REFLECTED[(b - REFLECT_SET) as usize].1;
                if attribute == "value" && self.is_textarea(id) {
                    return self.set_textarea_value(id, args, heap);
                }
                let mut value = string_argument(args, 0)?;
                if attribute == "value" {
                    self.keep_default(id);
                    if let Some(cleaned) = self.with_forest(|forest| forest.get_ref(id).filter(|node| node.is_element("input")).map(|node| crate::forms::values::cleaned(node, &value))) {
                        value = cleaned;
                    }
                }
                self.set_attribute(id, attribute, Some(value));
                Ok(Value::Undefined)
            }
            SELECT_VALUE_GET => {
                let options = self.options_of(id);
                Ok(Value::String(JsStr::from(self.selected_index(id).map(|i| self.option_value(options[i])).unwrap_or_default())))
            }
            SELECT_VALUE_SET => {
                let value = string_argument(args, 0)?;
                let options = self.options_of(id);
                if let Some(index) = options.iter().position(|o| self.option_value(*o) == value) {
                    self.choose_option(id, index);
                }
                Ok(Value::Undefined)
            }
            SELECT_INDEX_GET => Ok(Value::Number(self.selected_index(id).map_or(-1.0, |i| i as f64))),
            SELECT_INDEX_SET => {
                let index = match args.first() {
                    Some(Value::Number(n)) => *n,
                    Some(Value::Int(n)) => *n as f64,
                    _ => -1.0,
                };
                if index >= 0.0 && (index as usize) < self.options_of(id).len() {
                    self.choose_option(id, index as usize);
                }
                Ok(Value::Undefined)
            }
            SELECT_OPTIONS => Ok(self.list(self.options_of(id), true, heap)),
            SELECT_SELECTED_OPTIONS => {
                Ok(self.list(self.selected_options(id), true, heap))
            }
            SELECT_LENGTH => Ok(Value::Number(self.options_of(id).len() as f64)),
            OPTION_VALUE_GET => Ok(Value::String(JsStr::from(self.option_value(id)))),
            OPTION_VALUE_SET => {
                let value = string_argument(args, 0)?;
                self.set_attribute(id, "value", Some(value));
                Ok(Value::Undefined)
            }
            OPTION_TEXT => Ok(Value::String(JsStr::from(self.option_text(id)))),
            OPTION_LABEL => Ok(Value::String(JsStr::from(self.attribute(id, "label").unwrap_or_else(|| self.option_text(id))))),
            OPTION_SELECTED_GET => {
                let owner = self.owning_select(id);
                Ok(Value::Bool(owner.is_some_and(|select| self.selected_options(select).contains(&id))))
            }
            OPTION_SELECTED_SET => {
                let on = args.first().is_some_and(truthy);
                match (on, self.owning_select(id)) {
                    (true, Some(select)) if self.attribute(select, "multiple").is_some() => self.set_attribute(id, "selected", Some(String::new())),
                    (true, Some(select)) => {
                        if let Some(index) = self.options_of(select).iter().position(|o| *o == id) {
                            self.choose_option(select, index);
                        }
                    }
                    (false, _) => self.set_attribute(id, "selected", None),
                    _ => {}
                }
                Ok(Value::Undefined)
            }
            OPTION_DEFAULT_SELECTED_GET => Ok(Value::Bool(self.attribute(id, "selected").is_some())),
            OPTION_DEFAULT_SELECTED_SET => {
                let on = args.first().is_some_and(truthy);
                self.set_attribute(id, "selected", on.then(String::new));
                Ok(Value::Undefined)
            }
            b if (FLAG_GET..FLAG_GET + FLAGS.len() as u32).contains(&b) => {
                Ok(Value::Bool(self.attribute(id, FLAGS[(b - FLAG_GET) as usize].1).is_some()))
            }
            b if (FLAG_SET..FLAG_SET + FLAGS.len() as u32).contains(&b) => {
                let on = args.first().is_some_and(truthy);
                self.set_attribute(id, FLAGS[(b - FLAG_SET) as usize].1, on.then(String::new));
                Ok(Value::Undefined)
            }
            _ => Err(type_error("Unknown document binding")),
        }
    }

    /// The options of a select, in tree order (inside optgroups too).
    fn options_of(&self, select: usize) -> Vec<usize> {
        fn collect(node: &Node, out: &mut Vec<usize>) {
            for child in node.children().iter() {
                if child.is_element("option") {
                    out.push(child.id());
                } else if child.is_element("optgroup") {
                    collect(child, out);
                }
            }
        }
        self.with_forest(|f| {
            let mut out = Vec::new();
            if let Some(node) = f.get_ref(select) {
                collect(node, &mut out);
            }
            out
        })
    }

    /// The options that are selected: all those marked in a select that takes several, else one.
    fn selected_options(&self, select: usize) -> Vec<usize> {
        let options = self.options_of(select);
        if self.attribute(select, "multiple").is_some() {
            return options.into_iter().filter(|o| self.attribute(*o, "selected").is_some()).collect();
        }
        self.selected_index(select).map(|i| options[i]).into_iter().collect()
    }

    /// The index of the selected option: the first one marked `selected`, else, in a select that
    /// takes one, the first option that can be chosen. None when there is none.
    fn selected_index(&self, select: usize) -> Option<usize> {
        let options = self.options_of(select);
        options.iter().position(|o| self.attribute(*o, "selected").is_some()).or_else(|| {
            let single = self.attribute(select, "multiple").is_none();
            options.iter().position(|o| single && self.attribute(*o, "disabled").is_none())
        })
    }

    /// Makes option `index` the only selected one of the select.
    fn choose_option(&self, select: usize, index: usize) {
        for (i, option) in self.options_of(select).into_iter().enumerate() {
            self.set_attribute(option, "selected", (i == index).then(String::new));
        }
    }

    /// The select an option belongs to (its parent, or its optgroup's parent).
    fn owning_select(&self, option: usize) -> Option<usize> {
        let parent = self.with_forest(|f| f.parent_of(option).map(|(p, _)| p))?;
        let is_group = self.with_forest(|f| f.get_ref(parent).is_some_and(|n| n.is_element("optgroup")));
        if is_group { self.owning_select(parent) } else { Some(parent) }
    }

    /// An option's value: its `value` attribute, else its text.
    fn option_value(&self, option: usize) -> String {
        self.attribute(option, "value").unwrap_or_else(|| self.option_text(option))
    }

    /// An option's text with whitespace collapsed, as `option.text` gives it.
    fn option_text(&self, option: usize) -> String {
        let mut text = String::new();
        self.with_forest(|f| {
            if let Some(node) = f.get_ref(option) {
                dom_tree::text_content(node, &mut text);
            }
        });
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Whether the node is a `<textarea>`.
    /// Sets a text field's `value` attribute aside before its value is set.
    fn keep_default(&self, id: usize) {
        let Some(layout) = &self.layout else { return };
        let default = self.with_forest(|forest| {
            let node = forest.get_ref(id)?;
            crate::forms::keeps_typed_value(node).then(|| node.get_attribute("value").map(str::to_string))
        });
        if let Some(default) = default {
            layout.note_default(id, default);
        }
    }

    fn is_textarea(&self, id: usize) -> bool {
        self.with_forest(|f| f.get_ref(id).and_then(|n| n.tag_name()).is_some_and(|tag| tag.eq_ignore_ascii_case("textarea")))
    }

    /// The node's `style` or `classList` object, made once.
    fn companion(&self, id: usize, heap: &mut Heap, of: &RefCell<IdMap<usize, usize>>, owners: &RefCell<IdMap<usize, usize>>, proto: usize) -> Value {
        if let Some(object) = of.borrow().get(&id) {
            return Value::Object(*object);
        }
        let object = heap.alloc_object_with_prototype(Some(proto));
        of.borrow_mut().insert(id, object);
        owners.borrow_mut().insert(object, id);
        Value::Object(object)
    }

    fn attribute(&self, id: usize, name: &str) -> Option<String> {
        self.with_forest(|forest| forest.get_ref(id)?.get_attribute(name).map(str::to_string))
    }

    /// Sets, or with `None` removes, an attribute.
    fn set_attribute(&self, id: usize, name: &str, value: Option<String>) {
        // Writing the value an attribute already has changes nothing, so it touches nothing.
        let unchanged = self.with_forest(|forest| match forest.get_ref(id).map(Node::node_type) {
            Some(NodeType::Element { attributes, .. }) => match &value {
                Some(value) => attributes.iter().any(|a| a.name == name && a.value == *value),
                None => !attributes.iter().any(|a| a.name == name),
            },
            _ => true,
        });
        if unchanged {
            return;
        }
        self.attr_version.set(self.attr_version.get() + 1);
        if let (true, Some(name)) = (matches!(name, "id" | "name"), &value) {
            self.names.borrow_mut().insert(name.clone());
        }
        self.with_forest(|forest| {
            if let Some(node) = forest.get(id)
                && let NodeType::Element { attributes, .. } = node.node_type_mut()
            {
                match value {
                    Some(value) => match attributes.iter_mut().find(|a| a.name == name) {
                        Some(attribute) => attribute.value = value,
                        None => attributes.push(Attribute { name: name.to_string(), value }),
                    },
                    None => attributes.retain(|a| a.name != name),
                }
            }
        });
        if matches!(name, "src" | "srcset")
            && let Some(layout) = &self.layout
            && let Some(source) = self.with_forest(|forest| forest.get_ref(id).filter(|n| n.is_element("img")).and_then(crate::rendering::flow::image_source))
        {
            let open = self.attribute(id, "crossorigin").is_some_and(|how| !how.eq_ignore_ascii_case("use-credentials"));
            layout.image_changes.borrow_mut().push((id, source, open));
            self.loading.borrow_mut().insert(id);
        }
        // A link or script in the page that gets its address now loads now.
        if matches!(name, "href" | "rel" | "src") {
            let load = self.with_forest(|forest| {
                let node = forest.get_ref(id)?;
                let script = name == "src" && node.is_element("script");
                let link = name != "src" && node.is_element("link");
                ((script || link) && forest.is_connected(id)).then_some(dom_tree::Load { node: id, script, direct: true })
            });
            self.loads.borrow_mut().extend(load);
        }
    }

    fn attribute_call(&self, id: usize, binding: u32, args: &[Value], heap: &mut Heap) -> Result<Value, Value> {
        let name = crate::dom::attribute_name(&string_argument(args, 0)?).into_owned();
        let is_element = self.with_forest(|forest| match forest.get_ref(id) {
            Some(node) => Ok(matches!(node.node_type(), NodeType::Element { .. })),
            None => Err(()),
        });
        match is_element {
            Err(()) => return Err(type_error("Element no longer belongs to this document")),
            Ok(false) => return Err(type_error("Illegal invocation")),
            Ok(true) => {}
        }
        // A field whose value was typed or set shows that, whatever its attribute says.
        if name == "value"
            && let Some(layout) = &self.layout
            && let Some(default) = layout.field_defaults.borrow_mut().get_mut(&id)
        {
            return Ok(match binding {
                GET_ATTRIBUTE => default.clone().map_or(Value::Null, |s| Value::String(s.into())),
                HAS_ATTRIBUTE => Value::Bool(default.is_some()),
                SET_ATTRIBUTE => {
                    *default = Some(string_argument(args, 1)?);
                    crate::forms::note_default(id, default.clone());
                    Value::Undefined
                }
                _ => {
                    *default = None;
                    crate::forms::note_default(id, None);
                    Value::Undefined
                }
            });
        }
        match binding {
            GET_ATTRIBUTE => Ok(self.attribute(id, &name).map(|s| Value::String(s.into())).unwrap_or(Value::Null)),
            HAS_ATTRIBUTE => Ok(Value::Bool(self.attribute(id, &name).is_some())),
            SET_ATTRIBUTE => {
                let value = string_argument(args, 1)?;
                if name.is_empty() || name.chars().any(|c| matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ' | '\0' | '/' | '=' | '>')) {
                    return Err(dom_exception(heap, "InvalidCharacterError", "Invalid attribute name", 5));
                }
                self.set_attribute(id, &name, Some(value));
                Ok(Value::Undefined)
            }
            _ => {
                self.set_attribute(id, &name, None);
                Ok(Value::Undefined)
            }
        }
    }

    /// `getAttributeNames()`: the element's attribute names, in source order.
    fn attribute_names(&self, id: usize, heap: &mut Heap) -> Result<Value, Value> {
        let names = self.with_forest(|forest| match forest.get_ref(id) {
            Some(node) => match node.node_type() {
                NodeType::Element { attributes, .. } => Ok(attributes.iter().map(|a| a.name.clone()).collect::<Vec<String>>()),
                _ => Err(type_error("Illegal invocation")),
            },
            None => Err(type_error("Element no longer belongs to this document")),
        })?;
        let array = heap.alloc_array();
        for name in names {
            heap.array_push(array, Value::String(JsStr::from(name)));
        }
        Ok(Value::Array(array))
    }

    fn insert_adjacent(&self, id: usize, args: &[Value], heap: &mut Heap, html: bool) -> Result<Value, Value> {
        let position = string_argument(args, 0)?.to_ascii_lowercase();
        let text = string_argument(args, 1)?;
        if !matches!(position.as_str(), "beforebegin" | "afterbegin" | "beforeend" | "afterend") {
            return Err(dom_exception(heap, "SyntaxError", "Invalid insertion position", 12));
        }
        let outside = matches!(position.as_str(), "beforebegin" | "afterend");
        if self.root.borrow().id() == id && outside {
            return Err(dom_exception(heap, "HierarchyRequestError", "A document cannot contain text children", 3));
        }
        let nodes = if html {
            self.with_forest(|forest| {
                let context = if outside { forest.parent_of(id).map_or(id, |(parent, _)| parent) } else { id };
                dom_tree::parse_inside(forest, context, &text)
            })
        } else {
            vec![Node::new(NodeType::Text(text))]
        };
        nodes.iter().for_each(|node| self.note_names(node));
        self.with_forest(|forest| {
            let (parent, index) = if outside {
                // No parent: inserting alongside a detached root has no effect.
                let Some((parent, index)) = forest.parent_of(id) else { return };
                (parent, index + usize::from(position == "afterend"))
            } else {
                let Some(node) = forest.get_ref(id) else { return };
                (id, if position == "afterbegin" { node.children().len() - dom_tree::light(node).len() } else { node.children().len() })
            };
            if let Some(parent) = forest.get(parent) {
                for (offset, node) in nodes.into_iter().enumerate() {
                    parent.children_mut().insert(index + offset, node);
                }
            }
        });
        Ok(Value::Undefined)
    }

    fn style_call(&self, owner: usize, binding: u32, args: &[Value]) -> Result<Value, Value> {
        let mut declarations = dom_tree::parse_inline_style(&self.attribute(owner, "style").unwrap_or_default());
        let write = |declarations: &[(String, String)]| {
            let text = dom_tree::serialize_inline_style(declarations);
            self.set_attribute(owner, "style", (!text.is_empty()).then_some(text));
        };
        let set = |declarations: &mut Vec<(String, String)>, name: String, value: String| {
            declarations.retain(|(n, _)| *n != name);
            let value = value.trim();
            if !value.is_empty() {
                declarations.push((name, dom_tree::style_value(value)));
            }
        };
        // A value without its `!important`.
        fn plain(value: &str) -> &str {
            value.rsplit_once('!').filter(|(_, word)| word.trim().eq_ignore_ascii_case("important")).map_or(value, |(value, _)| value.trim_end())
        }
        match binding {
            CSS_TEXT_GET => Ok(Value::String(JsStr::from(dom_tree::serialize_inline_style(&declarations)))),
            CSS_TEXT_SET => {
                write(&dom_tree::parse_inline_style(&string_argument(args, 0)?));
                Ok(Value::Undefined)
            }
            STYLE_SET_PROPERTY => {
                let name = crate::css::style::property_name(&string_argument(args, 0)?);
                let mut value = args.get(1).map(string_value).transpose()?.unwrap_or_default();
                let priority = args.get(2).map(string_value).transpose()?.unwrap_or_default();
                if priority.eq_ignore_ascii_case("important") && !value.trim().is_empty() {
                    value.push_str(" !important");
                }
                set(&mut declarations, name, value);
                write(&declarations);
                Ok(Value::Undefined)
            }
            STYLE_LENGTH => Ok(Value::Int(declarations.len() as i32)),
            STYLE_ITEM => {
                let index = match args.first() {
                    Some(Value::Int(n)) => usize::try_from(*n).unwrap_or(usize::MAX),
                    Some(Value::Number(n)) => *n as usize,
                    _ => 0,
                };
                Ok(Value::String(JsStr::from(declarations.get(index).map(|(n, _)| n.clone()).unwrap_or_default())))
            }
            STYLE_PRIORITY => {
                let name = crate::css::style::property_name(&string_argument(args, 0)?);
                let important = declarations.iter().any(|(n, v)| *n == name && plain(v).len() < v.len());
                Ok(Value::String(JsStr::from(if important { "important" } else { "" }.to_string())))
            }
            STYLE_GET_PROPERTY | STYLE_REMOVE_PROPERTY => {
                let name = crate::css::style::property_name(&string_argument(args, 0)?);
                let old = declarations.iter().find(|(n, _)| *n == name).map(|(_, v)| plain(v).to_string()).unwrap_or_default();
                if binding == STYLE_REMOVE_PROPERTY {
                    declarations.retain(|(n, _)| *n != name);
                    write(&declarations);
                }
                Ok(Value::String(JsStr::from(old)))
            }
            b if (STYLE_GET..STYLE_GET + STYLE_PROPERTIES.len() as u32).contains(&b) => {
                let name = dom_tree::css_name(STYLE_PROPERTIES[(b - STYLE_GET) as usize]);
                Ok(Value::String(JsStr::from(declarations.iter().find(|(n, _)| *n == name).map(|(_, v)| plain(v).to_string()).unwrap_or_default())))
            }
            b if (STYLE_SET..STYLE_SET + STYLE_PROPERTIES.len() as u32).contains(&b) => {
                let name = dom_tree::css_name(STYLE_PROPERTIES[(b - STYLE_SET) as usize]);
                let value = args.first().map(string_value).transpose()?.unwrap_or_default();
                set(&mut declarations, name, value);
                write(&declarations);
                Ok(Value::Undefined)
            }
            _ => Err(type_error("Illegal invocation")),
        }
    }

    fn class_call(&self, owner: usize, binding: u32, args: &[Value]) -> Result<Value, Value> {
        let mut classes: Vec<String> = Vec::new();
        for name in self.attribute(owner, "class").unwrap_or_default().split_whitespace() {
            if !classes.iter().any(|known| known == name) {
                classes.push(name.to_string());
            }
        }
        let write = |classes: &[String]| self.set_attribute(owner, "class", Some(classes.join(" ")));
        match binding {
            CLASS_VALUE => Ok(Value::String(JsStr::from(self.attribute(owner, "class").unwrap_or_default()))),
            CLASS_VALUE_SET => {
                self.set_attribute(owner, "class", Some(string_argument(args, 0)?));
                Ok(Value::Undefined)
            }
            CLASS_LENGTH => Ok(Value::Int(classes.len() as i32)),
            CLASS_CONTAINS => Ok(Value::Bool(classes.contains(&string_argument(args, 0)?))),
            CLASS_ADD | CLASS_REMOVE => {
                for value in args {
                    let name = string_value(value)?;
                    if binding == CLASS_REMOVE {
                        classes.retain(|c| *c != name);
                    } else if !classes.contains(&name) {
                        classes.push(name);
                    }
                }
                write(&classes);
                Ok(Value::Undefined)
            }
            CLASS_TOGGLE => {
                let name = string_argument(args, 0)?;
                let on = match args.get(1) {
                    Some(Value::Undefined) | None => !classes.contains(&name),
                    Some(force) => truthy(force),
                };
                if !on {
                    classes.retain(|c| *c != name);
                } else if !classes.contains(&name) {
                    classes.push(name);
                }
                write(&classes);
                Ok(Value::Bool(on))
            }
            _ => Err(type_error("Illegal invocation")),
        }
    }
}

/// Copies of scripts that scripts created count as created too.
fn copied_scripts(node: &Node, copy: &Node, created: &mut Vec<usize>) {
    if node.is_element("script") && created.contains(&node.id()) {
        created.push(copy.id());
    }
    dom_tree::light(node).iter().zip(copy.children()).for_each(|(node, copy)| copied_scripts(node, copy, created));
}

fn element_node(tag: &str) -> Node {
    Node::new(NodeType::Element { tag_name: tag.to_string(), attributes: Vec::new(), events: Vec::new() })
}

/// JavaScript truthiness for the primitive values the bindings read.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Undefined | Value::Null => false,
        Value::Bool(b) => *b,
        Value::Int(n) => *n != 0,
        Value::Number(n) => *n != 0.0 && !n.is_nan(),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn type_error(message: &str) -> Value {
    Value::String(JsStr::from(format!("TypeError: {message}")))
}

fn dom_exception(heap: &mut Heap, name: &str, message: &str, code: i32) -> Value {
    // DOMException's constructor/prototype is not implemented yet.
    let object = heap.alloc_object();
    heap.set_prop(object, "name", Value::String(name.into()));
    heap.set_prop(object, "message", Value::String(message.into()));
    heap.set_prop(object, "code", Value::Int(code));
    Value::Object(object)
}

/// A name `createElement` accepts: what the HTML parser could have made.
fn valid_element_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == ':' || c == '_' || !c.is_ascii())
        && !name.contains(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>' | '\0'))
}

fn string_value(value: &Value) -> Result<String, Value> {
    match value {
        Value::Undefined | Value::Null | Value::Bool(_) | Value::Int(_) | Value::Number(_) | Value::BigInt(_) | Value::String(_) => {
            Ok(value.to_string())
        }
        // Converting an object may run script: the engine does it and calls again.
        _ => {
            liora::host::want_text(value);
            Err(type_error("DOM string conversion requires a primitive value"))
        }
    }
}

fn string_argument(args: &[Value], index: usize) -> Result<String, Value> {
    string_value(args.get(index).ok_or_else(|| type_error("Missing required argument"))?)
}

/// A nullable DOMString argument: null is the empty string, anything else converts as usual.
fn nullable_string_argument(args: &[Value], index: usize) -> Result<String, Value> {
    match args.get(index) {
        Some(Value::Null) => Ok(String::new()),
        _ => string_argument(args, index),
    }
}

fn find_id<'a>(node: &'a Node, id: &str) -> Option<&'a Node> {
    if node.get_attribute("id") == Some(id) {
        return Some(node);
    }
    dom_tree::light(node).iter().find_map(|child| find_id(child, id))
}
