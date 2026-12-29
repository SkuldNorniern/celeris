//! The `@font-face` rules of a page: which face a style asks for, and loading it once text needs it.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::{Look, PREFIX, WebFont};
use crate::networking::{NetworkManager, Uri};
use crate::rendering::{TextMeasure, TextStyle};

/// Fonts fetched at once.
const PARALLEL: usize = 6;
/// Arrived fonts wait this long for others, so a burst costs one layout.
const BATCH: Duration = Duration::from_millis(60);

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Source {
    Local(String),
    Url(String),
}

/// One `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FontFaceRule {
    /// The family in lower case.
    pub family: String,
    pub sources: Vec<Source>,
    /// The lightest and heaviest weight it draws.
    pub weight: (u16, u16),
    pub italic: bool,
    pub ranges: Vec<(u32, u32)>,
}

impl FontFaceRule {
    /// Reads what stands between the braces of the rule.
    pub(crate) fn parse(block: &str) -> Option<FontFaceRule> {
        let mut rule = FontFaceRule { family: String::new(), sources: Vec::new(), weight: (400, 400), italic: false, ranges: Vec::new() };
        for part in split(block, ';') {
            let Some((name, value)) = part.split_once(':') else { continue };
            rule.set(name.trim(), value.trim());
        }
        (!rule.family.is_empty() && !rule.sources.is_empty()).then_some(rule)
    }

    /// Takes one descriptor. A bad one is left out.
    pub(crate) fn set(&mut self, name: &str, value: &str) {
        match name.to_ascii_lowercase().as_str() {
            "font-family" => self.family = unquoted(value).to_lowercase(),
            "src" => {
                let sources = sources(value);
                if !sources.is_empty() {
                    self.sources = sources;
                }
            }
            "font-weight" => {
                let mut weights = value.split_whitespace().map(|word| match word.to_ascii_lowercase().as_str() {
                    "normal" => Some(400),
                    "bold" => Some(700),
                    number => number.parse::<f32>().ok().filter(|n| (1.0..=1000.0).contains(n)).map(|n| n.round() as u16),
                });
                if let Some(Some(first)) = weights.next() {
                    let second = weights.next().flatten().unwrap_or(first);
                    self.weight = (first.min(second), first.max(second));
                }
            }
            "font-style" => {
                let value = value.to_ascii_lowercase();
                self.italic = value.starts_with("italic") || value.starts_with("oblique");
            }
            "unicode-range" => self.ranges = value.split(',').filter_map(|range| unicode_range(range.trim())).collect(),
            _ => {}
        }
    }

    fn look(&self) -> Look {
        Look { weight: self.weight.0.max(400).min(self.weight.1), italic: self.italic, ranges: self.ranges.clone() }
    }

    /// How far the face is from a weight, by the standard's order of preference: lower is nearer.
    fn distance(&self, weight: u16) -> (u8, u16) {
        let (low, high) = self.weight;
        if (low..=high).contains(&weight) {
            return (0, 0);
        }
        let (above, own) = if low > weight { (true, low) } else { (false, high) };
        let away = own.abs_diff(weight);
        match weight {
            400..=500 if above && own <= 500 => (1, away),
            501.. if above => (1, away),
            _ if above => (3, away),
            _ => (2, away),
        }
    }
}

/// Splits at `at`, but not inside quotes or brackets.
fn split(text: &str, at: char) -> Vec<&str> {
    let (mut out, mut start, mut depth, mut quote, mut escaped) = (Vec::new(), 0, 0usize, None, false);
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if let Some(open) = quote {
            if c == open {
                quote = None;
            }
        } else {
            match c {
                '"' | '\'' => quote = Some(c),
                '(' => depth += 1,
                ')' => depth = depth.saturating_sub(1),
                _ if c == at && depth == 0 => {
                    out.push(&text[start..i]);
                    start = i + c.len_utf8();
                }
                _ => {}
            }
        }
    }
    out.push(&text[start..]);
    out
}

fn unquoted(text: &str) -> String {
    let text = text.trim();
    let quote = text.chars().next().filter(|c| matches!(c, '"' | '\''));
    match quote.and_then(|quote| text.strip_prefix(quote)?.strip_suffix(quote)) {
        Some(inner) => inner.replace("\\", ""),
        None => text.split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// The files and system fonts a `src` names that can be used, in order.
fn sources(value: &str) -> Vec<Source> {
    split(value, ',')
        .into_iter()
        .filter_map(|entry| {
            let entry = entry.trim();
            let open = entry.find('(')?;
            let close = open + closing(&entry[open..])?;
            let argument = unquoted(&entry[open + 1..close]);
            match entry[..open].trim().to_ascii_lowercase().as_str() {
                "local" => Some(Source::Local(argument)),
                "url" => {
                    // `format(…)` and `tech(…)`.
                    let hint = entry[close + 1..].to_ascii_lowercase();
                    let usable = !hint.contains("embedded-opentype") && !hint.contains("svg") && !hint.contains("collection");
                    (usable && !argument.is_empty()).then_some(Source::Url(argument))
                }
                _ => None,
            }
        })
        .collect()
}

/// Where the bracket that opens `text` closes.
fn closing(text: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(open), _) if c == open => quote = None,
            (None, ')') => return Some(i),
            _ => {}
        }
    }
    None
}

/// `U+26`, `U+0025-00FF` or `U+4??`.
fn unicode_range(text: &str) -> Option<(u32, u32)> {
    let digits = text.strip_prefix("U+").or_else(|| text.strip_prefix("u+"))?;
    let number = |digits: &str| (digits.len() <= 6).then(|| u32::from_str_radix(digits, 16).ok()).flatten();
    let (first, last) = match digits.split_once('-') {
        Some((first, last)) => (number(first)?, number(last)?),
        None => (number(&digits.replace('?', "0"))?, number(&digits.replace('?', "F"))?),
    };
    (first <= last && first <= 0x10_ffff).then_some((first, last.min(0x10_ffff)))
}

#[derive(Clone, Debug)]
enum State {
    /// No text needed it yet.
    Unused,
    Wanted,
    Loading,
    Ready(Arc<WebFont>),
    Failed,
}

struct Face {
    rule: FontFaceRule,
    /// The source in use, of those that are files.
    source: usize,
    state: State,
}

impl Face {
    fn url(&self) -> Option<&str> {
        self.rule.sources.iter().filter_map(|source| if let Source::Url(url) = source { Some(url.as_str()) } else { None }).nth(self.source)
    }

    /// The system font to use, once no file is left to try.
    fn local(&self) -> Option<&str> {
        self.rule.sources.iter().find_map(|source| if let Source::Local(name) = source { Some(name.as_str()) } else { None })
    }
}

type Asked = (*const [String], u16, bool);

/// The faces of one page.
#[derive(Default)]
pub(crate) struct PageFonts {
    rules: RefCell<Arc<Vec<FontFaceRule>>>,
    faces: RefCell<Vec<Face>>,
    /// What each style's families stand for. The families asked are kept, so their address is theirs.
    resolved: RefCell<HashMap<Asked, (Arc<[String]>, Arc<[String]>)>>,
    /// Some face is not loaded, so text has to be looked at.
    open: Cell<bool>,
    wanted: Cell<bool>,
}

impl PageFonts {
    /// Takes the page's rules, keeping what was loaded for those that stay.
    pub(crate) fn set_rules(&self, rules: Arc<Vec<FontFaceRule>>) -> bool {
        if Arc::ptr_eq(&rules, &self.rules.borrow()) || *rules == **self.rules.borrow() {
            return false;
        }
        let mut before = std::mem::take(&mut *self.faces.borrow_mut());
        *self.faces.borrow_mut() = rules
            .iter()
            .map(|rule| match before.iter().position(|face| face.rule == *rule) {
                Some(at) => before.swap_remove(at),
                None => Face { rule: rule.clone(), source: 0, state: State::Unused },
            })
            .collect();
        *self.rules.borrow_mut() = rules;
        self.changed();
        true
    }

    fn changed(&self) {
        self.resolved.borrow_mut().clear();
        self.open.set(self.faces.borrow().iter().any(|face| matches!(face.state, State::Unused)));
    }

    pub(crate) fn has_wanted(&self) -> bool {
        self.wanted.get()
    }

    fn resolve(&self, families: &Arc<[String]>, weight: u16, italic: bool) -> Arc<[String]> {
        let faces = self.faces.borrow();
        if faces.is_empty() {
            return Arc::clone(families);
        }
        let key = (Arc::as_ptr(families), weight, italic);
        if let Some((_, resolved)) = self.resolved.borrow().get(&key) {
            return Arc::clone(resolved);
        }
        let mut out = Vec::new();
        for family in families.iter() {
            let name = family.trim().to_lowercase();
            let own = || faces.iter().enumerate().filter(|(_, face)| face.rule.family == name);
            let Some(style) = own().map(|(_, face)| face.rule.italic).max_by_key(|own| *own == italic) else {
                out.push(family.clone());
                continue;
            };
            let near = own().filter(|(_, face)| face.rule.italic == style).map(|(_, face)| face.rule.distance(weight)).min();
            // Several faces of one weight share the characters among them; later rules go first.
            for (at, face) in own().filter(|(_, face)| face.rule.italic == style && Some(face.rule.distance(weight)) == near).collect::<Vec<_>>().into_iter().rev() {
                match &face.state {
                    State::Ready(font) => out.push(font.name.clone()),
                    State::Failed => out.extend(face.local().map(str::to_string)),
                    // Not a font's name: `note` finds the face by it.
                    State::Unused | State::Wanted | State::Loading => out.push(format!("{PREFIX}?{at}")),
                }
            }
        }
        let resolved: Arc<[String]> = if out == **families { Arc::clone(families) } else { out.into() };
        self.resolved.borrow_mut().insert(key, (Arc::clone(families), Arc::clone(&resolved)));
        resolved
    }

    fn note(&self, text: &str, families: &[String]) {
        for family in families {
            let Some(at) = family.strip_prefix(PREFIX).and_then(|rest| rest.strip_prefix('?')).and_then(|at| at.parse::<usize>().ok()) else { continue };
            let mut faces = self.faces.borrow_mut();
            let Some(face) = faces.get_mut(at).filter(|face| matches!(face.state, State::Unused)) else { continue };
            let ranges = &face.rule.ranges;
            let needed = |c: char| if ranges.is_empty() { !c.is_whitespace() } else { ranges.iter().any(|&(first, last)| (first..=last).contains(&(c as u32))) };
            if !text.chars().any(needed) {
                continue;
            }
            if face.url().is_some() {
                face.state = State::Wanted;
                self.wanted.set(true);
            } else {
                face.state = State::Failed;
            }
        }
    }
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<PageFonts>>> = const { RefCell::new(None) };
}

/// Runs `body` with the web fonts of a page in reach of [`resolve`] and [`note`].
pub(crate) fn with_fonts<T>(fonts: &Rc<PageFonts>, body: impl FnOnce() -> T) -> T {
    struct Restore(Option<Rc<PageFonts>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0.take());
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Rc::clone(fonts))));
    body()
}

/// The families of a style with the page's own faces in the place of their names.
pub(crate) fn resolve(families: &Arc<[String]>, weight: u16, italic: bool) -> Arc<[String]> {
    CURRENT.with_borrow(|fonts| match fonts {
        Some(fonts) => fonts.resolve(families, weight, italic),
        None => Arc::clone(families),
    })
}

/// Marks the faces a text needs that were not asked for.
pub(crate) fn note(text: &str, style: &TextStyle) {
    CURRENT.with_borrow(|fonts| {
        if let Some(fonts) = fonts.as_ref().filter(|fonts| fonts.open.get()) {
            fonts.note(text, &style.families);
        }
    });
}

/// A face's rule, and its font or none.
type Loaded = (FontFaceRule, Option<Arc<WebFont>>);

/// The font files a page is loading.
pub(crate) struct FontLoads {
    tx: tokio::sync::mpsc::UnboundedSender<Vec<Loaded>>,
    rx: tokio::sync::mpsc::UnboundedReceiver<Vec<Loaded>>,
    gate: Arc<tokio::sync::Semaphore>,
    outstanding: usize,
    arrived: Vec<Loaded>,
    applied: Instant,
}

impl Default for FontLoads {
    fn default() -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self { tx, rx, gate: Arc::new(tokio::sync::Semaphore::new(PARALLEL)), outstanding: 0, arrived: Vec::new(), applied: Instant::now() }
    }
}

impl FontLoads {
    /// Starts fetching the faces text needs. A file that several faces share is fetched once.
    pub(crate) fn start(&mut self, fonts: &PageFonts, base: &str, manager: &Arc<NetworkManager>, measure: &Arc<dyn TextMeasure>) {
        fonts.wanted.set(false);
        let base = Uri::parse(base).ok();
        let mut files: Vec<(String, Vec<FontFaceRule>)> = Vec::new();
        for face in fonts.faces.borrow_mut().iter_mut().filter(|face| matches!(face.state, State::Wanted)) {
            face.state = State::Loading;
            let url = match face.url() {
                Some(url) if url.starts_with("data:") => Some(url.to_string()),
                Some(url) => base.as_ref().and_then(|base| base.resolve_reference(url).ok()),
                None => None,
            };
            match (files.iter_mut().find(|(known, _)| url.as_ref() == Some(known)), url) {
                (Some((_, rules)), _) => rules.push(face.rule.clone()),
                (None, Some(url)) => files.push((url, vec![face.rule.clone()])),
                (None, None) => self.arrived.push((face.rule.clone(), None)),
            }
        }
        let origin = base.map(|base| base.origin()).unwrap_or_default();
        for (url, rules) in files {
            self.outstanding += 1;
            let Ok(runtime) = tokio::runtime::Handle::try_current() else {
                let _ = self.tx.send(rules.into_iter().map(|rule| (rule, None)).collect());
                continue;
            };
            let (tx, gate, manager, measure, origin) = (self.tx.clone(), Arc::clone(&self.gate), Arc::clone(manager), Arc::clone(measure), origin.clone());
            runtime.spawn(async move {
                let _turn = gate.acquire().await;
                let data = match manager.fetch_font(&url, &origin).await {
                    Ok(data) => Some(data),
                    Err(e) => {
                        log::warn!(target: "browser", "Font {} not used: {e}", shown(&url));
                        None
                    }
                };
                let unpacked = tokio::task::spawn_blocking(move || {
                    let unpack = |rule: FontFaceRule| {
                        let font = data.as_ref().and_then(|data| match super::add(data, &rule.look(), measure.as_ref()) {
                            Ok(font) => Some(font),
                            Err(e) => {
                                log::warn!(target: "browser", "Font {} not used: {e}", shown(&url));
                                None
                            }
                        });
                        (rule, font)
                    };
                    rules.into_iter().map(unpack).collect::<Vec<_>>()
                });
                let _ = tx.send(unpacked.await.unwrap_or_default());
            });
        }
    }

    /// Waits for the next file. False when none is on its way.
    pub(crate) async fn wait(&mut self) -> bool {
        if self.outstanding == 0 {
            return false;
        }
        let Some(fonts) = self.rx.recv().await else { return false };
        self.outstanding -= 1;
        self.arrived.extend(fonts);
        true
    }

    /// Gives the page the fonts that arrived. Returns whether text looks different now. Without
    /// `now`, a burst is waited for.
    pub(crate) fn apply(&mut self, fonts: &PageFonts, now: bool) -> bool {
        while let Ok(more) = self.rx.try_recv() {
            self.outstanding -= 1;
            self.arrived.extend(more);
        }
        if self.arrived.is_empty() || !(now || self.outstanding == 0 || self.applied.elapsed() >= BATCH) {
            return false;
        }
        self.applied = Instant::now();
        let mut changed = false;
        for (rule, font) in self.arrived.drain(..) {
            for face in fonts.faces.borrow_mut().iter_mut().filter(|face| matches!(face.state, State::Loading) && face.rule == rule) {
                face.state = match &font {
                    Some(font) => State::Ready(Arc::clone(font)),
                    None => {
                        face.source += 1;
                        if face.url().is_some() {
                            fonts.wanted.set(true);
                            State::Wanted
                        } else {
                            State::Failed
                        }
                    }
                };
                changed |= matches!(face.state, State::Ready(_)) || (matches!(face.state, State::Failed) && face.local().is_some());
            }
        }
        fonts.changed();
        changed
    }
}

/// An address short enough for the log.
fn shown(url: &str) -> &str {
    url.get(..url.len().min(200)).unwrap_or("")
}
