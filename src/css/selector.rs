#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub components: Vec<SelectorComponent>,
    pub specificity: Specificity,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SelectorComponent {
    Type(String),
    Id(String),
    Class(String),
    Universal,
    Descendant,
    Child,
    Adjacent,
    /// `~`: any earlier sibling.
    Sibling,
    PseudoClass(String), // :hover, :active, :first-child, etc.
    PseudoElement(String), // ::before, ::after
    Attribute(String, Option<String>), // [attr], [attr=value], [attr~=value], etc.
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Specificity(pub u32, pub u32, pub u32);

/// The pseudo-classes the standards name. One that is not here makes its rule invalid.
const PSEUDO_CLASSES: &[&str] = &[
    "active", "active-view-transition", "after", "any-link", "autofill", "before", "blank", "buffering", "checked", "current", "default", "defined", "disabled", "empty", "enabled",
    "first", "first-child", "first-letter", "first-line", "first-of-type", "focus", "focus-visible", "focus-within", "fullscreen", "future", "has-slotted", "host",
    "hover", "in-range", "indeterminate", "invalid", "last-child", "last-of-type", "left", "link", "local-link", "marker", "modal", "muted", "only-child",
    "only-of-type", "open", "optional", "out-of-range", "past", "paused", "picture-in-picture", "placeholder-shown", "playing", "popover-open",
    "read-only", "read-write", "required", "right", "root", "scope", "seeking", "stalled", "target", "target-current", "target-within", "user-invalid",
    "user-valid", "valid", "visited", "volume-locked",
    // What scroll bar parts are told apart by.
    "corner-present", "decrement", "double-button", "end", "horizontal", "increment", "no-button", "single-button", "start", "vertical", "window-inactive",
    "-webkit-any-link", "-webkit-autofill", "-webkit-drag", "-webkit-full-screen",
];
const PSEUDO_FUNCTIONS: &[&str] = &[
    "active-view-transition-type", "current", "dir", "has", "host", "host-context", "is", "lang", "matches", "nth-child", "nth-last-child", "nth-last-of-type",
    "nth-of-type", "state", "where", "-webkit-any",
];
const PSEUDO_ELEMENTS: &[&str] = &[
    "after", "backdrop", "before", "checkmark", "column", "cue", "cue-region", "details-content", "file-selector-button", "first-letter", "first-line",
    "grammar-error", "marker", "picker-icon", "placeholder", "scroll-marker", "scroll-marker-group", "search-text", "selection", "spelling-error",
    "target-text", "view-transition",
];
const ELEMENT_FUNCTIONS: &[&str] = &[
    "cue", "cue-region", "highlight", "part", "picker", "scroll-button", "slotted", "view-transition-group", "view-transition-image-pair",
    "view-transition-new", "view-transition-old",
];

impl SelectorComponent {
    /// Whether browsers know it. Every type, class and attribute is; a pseudo-class or
    /// pseudo-element has to be one of the standards', or a WebKit one all of them take.
    pub fn is_known(&self) -> bool {
        let (name, element) = match self {
            Self::PseudoClass(name) => (name, false),
            Self::PseudoElement(name) => (name, true),
            _ => return true,
        };
        let (head, argument) = match name.split_once('(') {
            Some((head, rest)) => (head, Some(rest.strip_suffix(')').unwrap_or(rest))),
            None => (name.as_str(), None),
        };
        let among = |names: &[&str]| names.iter().any(|known| known.eq_ignore_ascii_case(head));
        if head.starts_with("-celeris-") {
            return true;
        }
        match (element, argument) {
            (false, None) => among(PSEUDO_CLASSES),
            (false, Some(inner)) if head.eq_ignore_ascii_case("not") => super::parser::valid_selectors(inner),
            (false, Some(_)) => among(PSEUDO_FUNCTIONS),
            (true, None) => among(PSEUDO_ELEMENTS) || head.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("-webkit-")),
            (true, Some(_)) => among(ELEMENT_FUNCTIONS),
        }
    }
}

impl Selector {
    pub fn new(components: Vec<SelectorComponent>) -> Self {
        let specificity = Self::calculate_specificity(&components);
        Self {
            components,
            specificity,
        }
    }

    /// `:is()`, `:not()` and `:has()` weigh as much as the heaviest selector in them, `:where()`
    /// nothing, and `:nth-child()` a class with what follows its `of`.
    fn argument_specificity(name: &str) -> Specificity {
        let (head, rest) = name.split_once('(').unwrap_or((name, ""));
        let inner = rest.strip_suffix(')').unwrap_or(rest);
        let heaviest = |list: &str| {
            super::parser::split_top_commas(list)
                .iter()
                .filter_map(|part| super::parser::selector_of(part.trim_start().trim_start_matches(['>', '+', '~'])))
                .map(|selector| selector.specificity)
                .max_by_key(|Specificity(a, b, c)| (*a, *b, *c))
                .unwrap_or_default()
        };
        match head.to_ascii_lowercase().as_str() {
            "where" => Specificity::default(),
            "is" | "not" | "has" | "matches" | "-webkit-any" => heaviest(inner),
            "nth-child" | "nth-last-child" => {
                let Specificity(a, b, c) = inner.split_once(" of ").map(|(_, list)| heaviest(list)).unwrap_or_default();
                Specificity(a, b + 1, c)
            }
            _ => Specificity(0, 1, 0),
        }
    }

    fn calculate_specificity(components: &[SelectorComponent]) -> Specificity {
        let mut ids = 0;
        let mut classes = 0;
        let mut types = 0;

        for component in components {
            match component {
                SelectorComponent::Id(_) => ids += 1,
                SelectorComponent::PseudoClass(name) if name.contains('(') => {
                    let Specificity(a, b, c) = Self::argument_specificity(name);
                    ids += a;
                    classes += b;
                    types += c;
                }
                // The old spelling of `::before` and the like.
                SelectorComponent::PseudoClass(name) if matches!(name.as_str(), "before" | "after" | "first-line" | "first-letter") => types += 1,
                SelectorComponent::Class(_) | SelectorComponent::Attribute(_, _) | SelectorComponent::PseudoClass(_) => classes += 1,
                SelectorComponent::Type(_) | SelectorComponent::PseudoElement(_) => types += 1,
                _ => {}
            }
        }

        Specificity(ids, classes, types)
    }
}

impl Selector {
    /// The selector as CSS text, with single spaces between its parts.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for component in &self.components {
            match component {
                SelectorComponent::Type(name) => out.push_str(name),
                SelectorComponent::Id(name) => out.push_str(&format!("#{name}")),
                SelectorComponent::Class(name) => out.push_str(&format!(".{name}")),
                SelectorComponent::Universal => out.push('*'),
                SelectorComponent::Descendant => out.push(' '),
                SelectorComponent::Child => out.push_str(" > "),
                SelectorComponent::Adjacent => out.push_str(" + "),
                SelectorComponent::Sibling => out.push_str(" ~ "),
                SelectorComponent::PseudoClass(name) | SelectorComponent::PseudoElement(name) => out.push_str(name),
                SelectorComponent::Attribute(name, Some(value)) => out.push_str(&format!("[{name}={value}]")),
                SelectorComponent::Attribute(name, None) => out.push_str(&format!("[{name}]")),
            }
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}
