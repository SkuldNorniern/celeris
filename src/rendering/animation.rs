//! CSS animations and transitions. A layout asks [`Motion`] for the style an element shows at the
//! moment: its computed style, with the running animations' and transitions' values over it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::Color;
use super::background::{Layers, Picture, Shadow};
use super::computed::{self, Display, Len, LineHeight, Style, TransformOp, Viewport};
use crate::css::style::{host_of, is_pseudo_key};
use crate::css::{Declaration, Value};

/// How progress runs over a stretch of time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Easing {
    Linear,
    Cubic(f32, f32, f32, f32),
    /// The number of steps, and whether the first comes at the start.
    Steps(u32, bool),
}

impl Easing {
    pub const EASE: Easing = Easing::Cubic(0.25, 0.1, 0.25, 1.0);

    pub fn named(word: &str) -> Option<Self> {
        Some(match word {
            "linear" => Easing::Linear,
            "ease" => Self::EASE,
            "ease-in" => Easing::Cubic(0.42, 0.0, 1.0, 1.0),
            "ease-out" => Easing::Cubic(0.0, 0.0, 0.58, 1.0),
            "ease-in-out" => Easing::Cubic(0.42, 0.0, 0.58, 1.0),
            "step-start" => Easing::Steps(1, true),
            "step-end" => Easing::Steps(1, false),
            _ => return None,
        })
    }

    pub fn at(self, x: f32) -> f32 {
        match self {
            Easing::Linear => x,
            Easing::Steps(count, at_start) => {
                let count = count.max(1) as f32;
                ((x * count).floor() + if at_start && x < 1.0 { 1.0 } else { 0.0 }).min(count) / count
            }
            Easing::Cubic(x1, y1, x2, y2) => {
                if x <= 0.0 || x >= 1.0 {
                    return x.clamp(0.0, 1.0);
                }
                let curve = |a: f32, b: f32, t: f32| ((1.0 - 3.0 * b + 3.0 * a) * t + 3.0 * b - 6.0 * a) * t * t + 3.0 * a * t;
                // `x` grows with the parameter, so halving finds it.
                let (mut low, mut high) = (0.0f32, 1.0f32);
                for _ in 0..20 {
                    let middle = (low + high) / 2.0;
                    if curve(x1, x2, middle) < x { low = middle } else { high = middle }
                }
                curve(y1, y2, (low + high) / 2.0)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

/// The `animation-*` lists of an element. A list shorter than the names repeats.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Animations {
    pub names: Vec<String>,
    /// In milliseconds.
    pub durations: Vec<f32>,
    pub delays: Vec<f32>,
    pub counts: Vec<f32>,
    pub directions: Vec<Direction>,
    /// Whether the first frame shows before the start, and the last after the end.
    pub fills: Vec<(bool, bool)>,
    pub easings: Vec<Easing>,
    pub paused: Vec<bool>,
}

/// The `transition-*` lists of an element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Transitions {
    pub properties: Vec<String>,
    pub durations: Vec<f32>,
    pub delays: Vec<f32>,
    pub easings: Vec<Easing>,
}

fn nth<T: Copy>(list: &[T], i: usize, or: T) -> T {
    if list.is_empty() { or } else { list[i % list.len()] }
}

/// The frames of a `@keyframes` rule: when each is (0 to 1), and what it sets.
pub type Keyframes = Vec<(f32, Arc<Vec<Declaration>>)>;

pub fn keyframes(rules: &[crate::css::Keyframe]) -> Keyframes {
    let mut out: Keyframes = Vec::new();
    for rule in rules {
        let declarations = Arc::new(rule.declarations.clone());
        for selector in rule.selector.split(',') {
            let at = match selector.trim().to_ascii_lowercase().as_str() {
                "from" => Some(0.0),
                "to" => Some(1.0),
                text => text.strip_suffix('%').and_then(|n| n.trim().parse::<f32>().ok()).map(|n| n / 100.0),
            };
            if let Some(at) = at.filter(|at| (0.0..=1.0).contains(at)) {
                out.push((at, Arc::clone(&declarations)));
            }
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out
}

/// Something the page is told about its motion.
#[derive(Clone, Debug, PartialEq)]
pub struct MotionEvent {
    pub node: usize,
    pub kind: &'static str,
    /// The animation's name, or the transition's property.
    pub name: String,
    pub elapsed: f32,
    pub pseudo: &'static str,
}

struct Run {
    name: String,
    started: f64,
    paused_at: Option<f64>,
    iteration: Option<u32>,
    done: bool,
}

/// How an animation a script made runs, as its `Animation` object last told.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// In milliseconds.
    pub delay: f64,
    pub duration: f64,
    pub count: f64,
    /// The iteration it starts in, with fractions.
    pub start: f64,
    pub direction: Direction,
    pub fill: (bool, bool),
    /// Where it was at the moment it was told, and how fast it goes from there. 0 holds it.
    pub current: f64,
    pub rate: f64,
}

struct Scripted {
    key: u32,
    frames: Keyframes,
    easing: Easing,
    timing: Timing,
    told: f64,
}

struct Change {
    property: &'static str,
    from: Rc<Style>,
    to: Rc<Style>,
    started: f64,
    delay: f32,
    duration: f32,
    easing: Easing,
}

struct Shown {
    layout: u64,
    base: Rc<Style>,
    shown: Rc<Style>,
}

/// The running motion of a page, kept from one layout to the next.
#[derive(Default)]
pub struct Motion {
    /// The time of the layout in progress, in milliseconds.
    pub now: f64,
    layout: u64,
    pub keyframes: Arc<HashMap<String, Keyframes>>,
    runs: HashMap<usize, Vec<Run>>,
    changes: HashMap<usize, Vec<Change>>,
    /// What `element.animate()` started, in the order it was.
    scripted: HashMap<usize, Vec<Scripted>>,
    last: HashMap<usize, Shown>,
    seen: HashSet<usize>,
    /// The elements that look different at the next moment.
    pub moving: HashSet<usize>,
    /// When something that stands still now starts or ends.
    pub wake: Option<f64>,
    pub events: Vec<MotionEvent>,
}

impl Motion {
    pub fn begin(&mut self, now: f64, keyframes: Arc<HashMap<String, Keyframes>>) {
        self.now = now;
        self.layout += 1;
        self.keyframes = keyframes;
        self.seen.clear();
        self.moving.clear();
        self.wake = None;
    }

    pub fn end(&mut self) {
        // What is no longer shown starts anew when it comes back.
        let seen = &self.seen;
        self.runs.retain(|node, _| seen.contains(node));
        self.changes.retain(|node, _| seen.contains(node));
        let layout = self.layout;
        self.last.retain(|_, shown| shown.layout == layout);
    }

    fn wake_at(&mut self, at: f64) {
        self.wake = Some(self.wake.map_or(at, |wake| wake.min(at)));
    }

    fn tell(&mut self, node: usize, kind: &'static str, name: &str, elapsed: f32) {
        let pseudo = match node == host_of(node) {
            true => "",
            false if !is_pseudo_key(node) => "::marker",
            false if node == crate::css::style::pseudo_key(host_of(node), crate::css::style::Pseudo::Before) => "::before",
            false => "::after",
        };
        self.events.push(MotionEvent { node: host_of(node), kind, name: name.to_string(), elapsed: elapsed / 1000.0, pseudo });
    }

    /// Starts an animation of a script, or tells how one goes on.
    pub fn script(&mut self, node: usize, key: u32, now: f64, css: &str, timing: Timing) {
        let sheet = crate::css::parser::CssParser::new(css.to_string()).parse();
        let mut frames = Keyframes::new();
        let mut easing = Easing::Linear;
        for rule in sheet.rules() {
            match rule {
                crate::css::Rule::AtRule(crate::css::rules::AtRule::Keyframes { keyframes: rules, .. }) => frames = keyframes(rules),
                crate::css::Rule::StyleRule { declarations, .. } => easing = declarations.first().and_then(|d| computed::easing(&d.value)).unwrap_or(easing),
                _ => {}
            }
        }
        let made = Scripted { key, frames, easing, timing, told: now };
        let own = self.scripted.entry(node).or_default();
        match own.iter_mut().find(|one| one.key == key) {
            Some(known) => *known = made,
            None => own.push(made),
        }
    }

    /// Ends an animation of a script.
    pub fn unscript(&mut self, node: usize, key: u32) -> bool {
        let Some(own) = self.scripted.get_mut(&node) else { return false };
        let before = own.len();
        own.retain(|one| one.key != key);
        let ended = own.len() != before;
        if own.is_empty() {
            self.scripted.remove(&node);
        }
        ended
    }

    fn with_scripted(&mut self, node: usize, base: Rc<Style>, parent: &Style, viewport: Viewport) -> Rc<Style> {
        let Some(own) = self.scripted.get(&node) else { return base };
        let mut out: Option<Style> = None;
        let (mut stamped, mut moves, mut wake) = (false, false, None::<f64>);
        for Scripted { frames, easing, timing, told, .. } in own {
            let local = timing.current + (self.now - told) * timing.rate - timing.delay;
            let whole = if timing.duration > 0.0 && timing.count > 0.0 { timing.duration * timing.count } else { 0.0 };
            let passed = if local < 0.0 {
                if timing.rate > 0.0 {
                    wake = Some(wake.map_or(f64::MAX, |at| at).min(self.now - local / timing.rate));
                }
                if !timing.fill.0 { continue }
                0.0
            } else if local >= whole {
                moves |= timing.rate < 0.0;
                if !timing.fill.1 { continue }
                timing.count
            } else {
                moves |= timing.rate != 0.0;
                local / timing.duration
            } + timing.start;
            let ended = passed > 0.0 && passed.fract() == 0.0 && local >= whole;
            let (iteration, at) = if ended { (passed - 1.0, 1.0) } else { (passed.floor(), passed.fract() as f32) };
            let odd = iteration as u64 % 2 == 1;
            let backwards = match timing.direction {
                Direction::Normal => false,
                Direction::Reverse => true,
                Direction::Alternate => odd,
                Direction::AlternateReverse => !odd,
            };
            let at = easing.at(if backwards { 1.0 - at } else { at });
            stamped |= sample(frames, at, Easing::Linear, out.get_or_insert_with(|| (*base).clone()), parent, viewport);
        }
        if moves {
            self.moving.insert(node);
        }
        if let Some(at) = wake {
            self.wake_at(at);
        }
        let Some(mut style) = out else { return base };
        if stamped {
            style.stamp = super::flow::next_stamp();
        }
        Rc::new(style)
    }

    /// What `node` shows now, when its computed style is `base`.
    pub fn show(&mut self, node: usize, base: Rc<Style>, parent: &Style, viewport: Viewport) -> Rc<Style> {
        if base.animations.is_none() && base.transitions.is_none() && !self.last.contains_key(&node) {
            return self.with_scripted(node, base, parent, viewport);
        }
        if base.display == Display::None {
            return base;
        }
        self.seen.insert(node);
        let mut shown = self.transitioned(node, &base);
        if let Some(animations) = base.animations.clone() {
            shown = self.animated(node, shown, &animations, parent, viewport);
        } else {
            self.runs.remove(&node);
        }
        self.last.insert(node, Shown { layout: self.layout, base, shown: Rc::clone(&shown) });
        self.with_scripted(node, shown, parent, viewport)
    }

    fn transitioned(&mut self, node: usize, base: &Rc<Style>) -> Rc<Style> {
        let before = self.last.get(&node).filter(|last| last.layout + 1 >= self.layout).map(|last| (Rc::clone(&last.base), Rc::clone(&last.shown)));
        if let (Some((before, shown)), Some(transitions)) = (before, &base.transitions)
            && !Rc::ptr_eq(&before, base)
        {
            for property in PROPERTIES {
                if !differs(property, &before, base) {
                    continue;
                }
                let changes = self.changes.entry(node).or_default();
                changes.retain(|change| change.property != *property);
                let Some(i) = transitions.properties.iter().rposition(|name| covers(name, property)) else { continue };
                let (duration, delay) = (nth(&transitions.durations, i, 0.0).max(0.0), nth(&transitions.delays, i, 0.0));
                if duration + delay <= 0.0 || !blends(property, &shown, base) {
                    continue;
                }
                let change = Change { property, from: Rc::clone(&shown), to: Rc::clone(base), started: self.now, delay, duration, easing: nth(&transitions.easings, i, Easing::EASE) };
                changes.push(change);
                self.tell(node, "transitionrun", property, 0.0);
                self.tell(node, "transitionstart", property, 0.0);
            }
        }
        let Some(mut changes) = self.changes.remove(&node) else { return Rc::clone(base) };
        let mut out = (**base).clone();
        let mut stamped = false;
        changes.retain(|change| {
            let at = (self.now - change.started) as f32 - change.delay;
            if at >= change.duration {
                self.tell(node, "transitionend", change.property, change.duration);
                return false;
            }
            if at < 0.0 {
                self.wake_at(change.started + change.delay as f64);
            } else {
                self.moving.insert(node);
            }
            let t = if change.duration > 0.0 { change.easing.at((at / change.duration).clamp(0.0, 1.0)) } else { 0.0 };
            blend(change.property, &mut out, &change.from, &change.to, t);
            stamped |= inherits(change.property);
            true
        });
        if changes.is_empty() {
            return Rc::clone(base);
        }
        self.changes.insert(node, changes);
        if stamped {
            out.stamp = super::flow::next_stamp();
        }
        Rc::new(out)
    }

    fn animated(&mut self, node: usize, base: Rc<Style>, animations: &Animations, parent: &Style, viewport: Viewport) -> Rc<Style> {
        let mut old = self.runs.remove(&node).unwrap_or_default();
        let mut runs = Vec::new();
        let mut out: Option<Style> = None;
        let mut stamped = false;
        let all = Arc::clone(&self.keyframes);
        for (i, name) in animations.names.iter().enumerate() {
            let Some(frames) = all.get(name) else { continue };
            let mut run = match old.iter().position(|run| run.name == *name) {
                Some(at) => old.remove(at),
                None => Run { name: name.clone(), started: self.now, paused_at: None, iteration: None, done: false },
            };
            match (nth(&animations.paused, i, false), run.paused_at) {
                (true, None) => run.paused_at = Some(self.now),
                (false, Some(at)) => {
                    run.started += self.now - at;
                    run.paused_at = None;
                }
                _ => {}
            }
            let duration = nth(&animations.durations, i, 0.0).max(0.0);
            let delay = nth(&animations.delays, i, 0.0);
            let count = nth(&animations.counts, i, 1.0).max(0.0);
            let (before, after) = nth(&animations.fills, i, (false, false));
            let direction = nth(&animations.directions, i, Direction::Normal);
            let easing = nth(&animations.easings, i, Easing::EASE);
            let local = run.paused_at.unwrap_or(self.now) - run.started - delay as f64;
            // The part of the animation passed, in iterations.
            let total = if duration > 0.0 { count as f64 } else { 0.0 };
            let passed = if duration > 0.0 { local / duration as f64 } else { 0.0 };
            let place = if local < 0.0 {
                if run.paused_at.is_none() {
                    self.wake_at(run.started + delay as f64);
                }
                before.then_some(0.0)
            } else {
                if run.iteration.is_none() {
                    run.iteration = Some(0);
                    self.tell(node, "animationstart", name, 0.0);
                }
                if passed >= total {
                    if !run.done {
                        run.done = true;
                        self.tell(node, "animationend", name, duration * if count.is_finite() { count } else { 0.0 });
                    }
                    after.then_some(if duration > 0.0 { total } else { count.min(1.0e6) as f64 })
                } else {
                    run.done = false;
                    let iteration = passed.floor() as u32;
                    if run.iteration != Some(iteration) {
                        run.iteration = Some(iteration);
                        self.tell(node, "animationiteration", name, duration * iteration as f32);
                    }
                    if run.paused_at.is_none() {
                        self.moving.insert(node);
                    }
                    Some(passed)
                }
            };
            runs.push(run);
            let Some(place) = place else { continue };
            // An end on a whole iteration shows that iteration's last moment.
            let ended = place > 0.0 && passed >= total && place.fract() == 0.0;
            let (iteration, at) = if ended { (place - 1.0, 1.0) } else { (place.floor(), place.fract() as f32) };
            let odd = iteration as u64 % 2 == 1;
            let backwards = match direction {
                Direction::Normal => false,
                Direction::Reverse => true,
                Direction::Alternate => odd,
                Direction::AlternateReverse => !odd,
            };
            let at = if backwards { 1.0 - at } else { at };
            let style = out.get_or_insert_with(|| (*base).clone());
            stamped |= sample(frames, at, easing, style, parent, viewport);
        }
        if !runs.is_empty() {
            self.runs.insert(node, runs);
        }
        let Some(mut style) = out else { return base };
        // Its children keep their styles unless something they inherit moves.
        if stamped {
            style.stamp = super::flow::next_stamp();
        }
        Rc::new(style)
    }
}

/// Puts the frames' values at `at` over `style`. Returns whether children inherit any of them.
fn sample(frames: &Keyframes, at: f32, easing: Easing, style: &mut Style, parent: &Style, viewport: Viewport) -> bool {
    let mut names: Vec<&str> = Vec::new();
    for declaration in frames.iter().flat_map(|(_, declarations)| declarations.iter()) {
        if declaration.property != "animation-timing-function" && !names.contains(&declaration.property.as_str()) {
            names.push(&declaration.property);
        }
    }
    let of = |declarations: &'_ Arc<Vec<Declaration>>, name: &str| declarations.iter().rfind(|d| d.property == name).cloned();
    // Each property has its own frames around the moment; one it lacks at an end is the style's own.
    let (mut from, mut to) = (style.clone(), style.clone());
    let mut progress = Vec::with_capacity(names.len());
    for name in names {
        let low = frames.iter().rev().filter(|(when, _)| *when <= at).find_map(|(when, d)| of(d, name).map(|v| (*when, v, d)));
        let high = frames.iter().filter(|(when, _)| *when > at).find_map(|(when, d)| of(d, name).map(|v| (*when, v)));
        let start = low.as_ref().map_or(0.0, |(when, ..)| *when);
        let end = high.as_ref().map_or(1.0, |(when, _)| *when);
        let own = low
            .as_ref()
            .and_then(|(_, _, d)| of(d, "animation-timing-function"))
            .and_then(|d| computed::easing(&d.value))
            .unwrap_or(easing);
        let t = if end > start { own.at(((at - start) / (end - start)).clamp(0.0, 1.0)) } else { 0.0 };
        if let Some((_, declaration, _)) = &low {
            computed::apply_one(declaration, &mut from, parent, viewport);
        }
        // Past its last frame a property stays there when that is the end.
        match (&high, &low) {
            (Some((_, declaration)), _) => computed::apply_one(declaration, &mut to, parent, viewport),
            (None, Some((when, declaration, _))) if *when >= 1.0 => computed::apply_one(declaration, &mut to, parent, viewport),
            _ => {}
        }
        progress.push((name.to_ascii_lowercase(), t));
    }
    style.holds |= from.holds | to.holds;
    let mut stamped = false;
    for (name, t) in progress {
        for property in PROPERTIES.iter().filter(|property| covers(&name, property)) {
            blend(property, style, &from, &to, t);
            stamped |= inherits(property);
        }
    }
    stamped
}

/// The properties that move, in the order they are blended.
const PROPERTIES: &[&str] = &[
    "opacity", "transform", "transform-origin", "background-color", "background-image", "color", "border-color", "border-width", "border-radius", "box-shadow",
    "width", "height", "min-width", "max-width", "min-height", "max-height", "top", "right", "bottom", "left",
    "margin-top", "margin-right", "margin-bottom", "margin-left", "padding-top", "padding-right", "padding-bottom", "padding-left",
    "font-size", "line-height", "letter-spacing", "row-gap", "column-gap", "flex-grow", "flex-shrink", "flex-basis", "visibility", "z-index",
];

fn inherits(property: &str) -> bool {
    matches!(property, "color" | "font-size" | "line-height" | "letter-spacing" | "visibility")
}

/// Whether a property named in a style sheet, maybe a shorthand, stands for `property` too.
fn covers(name: &str, property: &str) -> bool {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    if name == "all" || name == property {
        return true;
    }
    match name {
        "background" | "margin" | "padding" | "border" | "gap" | "flex" => property.strip_prefix(name).is_some_and(|rest| rest.starts_with('-')) && property != "border-radius" || name == "gap" && property.ends_with("-gap"),
        "translate" | "rotate" | "scale" => property == "transform",
        "background-position" | "background-size" => property == "background-image",
        "inset" => matches!(property, "top" | "right" | "bottom" | "left"),
        "inset-block" => matches!(property, "top" | "bottom"),
        "inset-inline" => matches!(property, "left" | "right"),
        "font" => matches!(property, "font-size" | "line-height"),
        "border-top" | "border-right" | "border-bottom" | "border-left" => matches!(property, "border-color" | "border-width"),
        "inline-size" => property == "width",
        "block-size" => property == "height",
        "margin-inline" => matches!(property, "margin-left" | "margin-right"),
        "margin-block" => matches!(property, "margin-top" | "margin-bottom"),
        "padding-inline" => matches!(property, "padding-left" | "padding-right"),
        "padding-block" => matches!(property, "padding-top" | "padding-bottom"),
        _ => (name.starts_with("border-") && name.ends_with("-color") && property == "border-color")
            || (name.starts_with("border-") && name.ends_with("-width") && property == "border-width")
            || (name.starts_with("border-") && name.ends_with("-radius") && property == "border-radius"),
    }
}

/// The box side a property is about: top, right, bottom, left.
fn side(property: &str) -> usize {
    match property.rsplit('-').next() {
        Some("right") => 1,
        Some("bottom") => 2,
        Some("left") => 3,
        _ => 0,
    }
}

fn length_of<'s>(property: &str, style: &'s Style) -> Option<&'s Len> {
    Some(match property {
        "width" => &style.width,
        "height" => &style.height,
        "min-width" => &style.min_width,
        "max-width" => &style.max_width,
        "min-height" => &style.min_height,
        "max-height" => &style.max_height,
        "flex-basis" => &style.basis,
        "top" | "right" | "bottom" | "left" => &style.inset[side(property)],
        _ if property.starts_with("margin-") => &style.margin[side(property)],
        _ if property.starts_with("padding-") => &style.padding[side(property)],
        _ => return None,
    })
}

fn length_mut<'s>(property: &str, style: &'s mut Style) -> Option<&'s mut Len> {
    Some(match property {
        "width" => &mut style.width,
        "height" => &mut style.height,
        "min-width" => &mut style.min_width,
        "max-width" => &mut style.max_width,
        "min-height" => &mut style.min_height,
        "max-height" => &mut style.max_height,
        "flex-basis" => &mut style.basis,
        "top" | "right" | "bottom" | "left" => &mut style.inset[side(property)],
        _ if property.starts_with("margin-") => &mut style.margin[side(property)],
        _ if property.starts_with("padding-") => &mut style.padding[side(property)],
        _ => return None,
    })
}

fn differs(property: &str, a: &Style, b: &Style) -> bool {
    if let (Some(a), Some(b)) = (length_of(property, a), length_of(property, b)) {
        return a != b;
    }
    match property {
        "opacity" => a.opacity != b.opacity,
        "transform" => a.translate != b.translate || a.transform_ops != b.transform_ops,
        "transform-origin" => a.transform_origin != b.transform_origin,
        "background-color" => a.background != b.background,
        "background-image" => a.layers != b.layers,
        "color" => a.color != b.color,
        "border-color" => a.border_color != b.border_color && (a.border != [0.0; 4] || b.border != [0.0; 4]),
        "border-width" => a.border != b.border,
        "border-radius" => a.radii != b.radii,
        "box-shadow" => a.shadows != b.shadows,
        "font-size" => a.font_size != b.font_size,
        "line-height" => a.line_height != b.line_height,
        "letter-spacing" => a.tracking != b.tracking,
        "row-gap" => a.row_gap != b.row_gap,
        "column-gap" => a.column_gap != b.column_gap,
        "flex-grow" => a.grow != b.grow,
        "flex-shrink" => a.shrink != b.shrink,
        "visibility" => a.visible != b.visible,
        "z-index" => a.z_index != b.z_index,
        _ => false,
    }
}

/// Whether there is anything between the two values: a transition only runs when there is.
fn blends(property: &str, a: &Style, b: &Style) -> bool {
    if let (Some(a), Some(b)) = (length_of(property, a), length_of(property, b)) {
        return !a.is_auto() && !b.is_auto();
    }
    match property {
        "background-image" => match (&a.layers, &b.layers) {
            (Some(a), Some(b)) => a.pictures.len() == b.pictures.len() && a.pictures.iter().zip(&b.pictures).all(|(a, b)| a == b || picture(a, b, 0.5).is_some()),
            _ => false,
        },
        "z-index" => a.z_index.is_some() && b.z_index.is_some(),
        "line-height" => line(a.line_height, b.line_height, 0.5).is_some(),
        _ => true,
    }
}

fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn len(a: Len, b: Len, t: f32) -> Len {
    match (a, b) {
        (Len::Fixed { px, pct }, Len::Fixed { px: px2, pct: pct2 }) => Len::Fixed { px: mix(px, px2, t), pct: mix(pct, pct2, t) },
        _ => if t < 0.5 { a } else { b },
    }
}

fn line(a: LineHeight, b: LineHeight, t: f32) -> Option<LineHeight> {
    match (a, b) {
        (LineHeight::Factor(a), LineHeight::Factor(b)) => Some(LineHeight::Factor(mix(a, b, t))),
        (LineHeight::Px(a), LineHeight::Px(b)) => Some(LineHeight::Px(mix(a, b, t))),
        _ => None,
    }
}

/// Between two colours, each weighted by how opaque it is.
pub(super) fn colour(a: Color, b: Color, t: f32) -> Color {
    let ((r1, g1, b1, a1), (r2, g2, b2, a2)) = (a.rgba(), b.rgba());
    let alpha = mix(a1 as f32, a2 as f32, t).clamp(0.0, 255.0);
    if alpha <= 0.0 {
        return Color::new(r2, g2, b2, 0);
    }
    let channel = |x: u8, y: u8| (mix(x as f32 * a1 as f32, y as f32 * a2 as f32, t) / alpha).round().clamp(0.0, 255.0) as u8;
    Color::new(channel(r1, r2), channel(g1, g2), channel(b1, b2), alpha.round() as u8)
}

const CLEAR: Color = Color::new(0, 0, 0, 0);

fn shadows(a: &[Shadow], b: &[Shadow], t: f32) -> Vec<Shadow> {
    (0..a.len().max(b.len()))
        .map(|i| {
            let none = |other: &Shadow| Shadow { x: 0.0, y: 0.0, blur: 0.0, spread: 0.0, color: CLEAR, inset: other.inset };
            let (from, to) = match (a.get(i), b.get(i)) {
                (Some(a), Some(b)) => (*a, *b),
                (Some(a), None) => (*a, none(a)),
                (None, Some(b)) => (none(b), *b),
                (None, None) => unreachable!("one of the lists is this long"),
            };
            if from.inset != to.inset {
                return if t < 0.5 { from } else { to };
            }
            Shadow { x: mix(from.x, to.x, t), y: mix(from.y, to.y, t), blur: mix(from.blur, to.blur, t).max(0.0), spread: mix(from.spread, to.spread, t), color: colour(from.color, to.color, t), inset: from.inset }
        })
        .collect()
}

fn picture(a: &Picture, b: &Picture, t: f32) -> Option<Picture> {
    let stops = |a: &[super::background::Stop], b: &[super::background::Stop]| -> Option<Vec<super::background::Stop>> {
        (a.len() == b.len()).then(|| {
            a.iter()
                .zip(b)
                .map(|(a, b)| super::background::Stop { color: colour(a.color, b.color, t), at: a.at.zip(b.at).map(|(a, b)| len(a, b, t)).or(if t < 0.5 { a.at } else { b.at }) })
                .collect()
        })
    };
    match (a, b) {
        (Picture::Linear { line: l1, stops: s1, repeating: r1 }, Picture::Linear { line: l2, stops: s2, repeating: r2 }) if r1 == r2 => {
            let line = match (l1, l2) {
                (super::background::Line::Angle(a), super::background::Line::Angle(b)) => super::background::Line::Angle(mix(*a, *b, t)),
                _ if l1 == l2 => *l1,
                _ => return None,
            };
            Some(Picture::Linear { line, stops: stops(s1, s2)?, repeating: *r1 })
        }
        (Picture::Radial { circle, extent, at, stops: s1, repeating }, Picture::Radial { circle: c2, extent: e2, at: at2, stops: s2, repeating: r2 }) if circle == c2 && extent == e2 && repeating == r2 => {
            Some(Picture::Radial { circle: *circle, extent: *extent, at: [len(at[0], at2[0], t), len(at[1], at2[1], t)], stops: stops(s1, s2)?, repeating: *repeating })
        }
        _ => None,
    }
}

fn layers(a: &Layers, b: &Layers, t: f32) -> Layers {
    let near = if t < 0.5 { a } else { b };
    let mut out = near.clone();
    if a.pictures.len() == b.pictures.len() {
        out.pictures = a.pictures.iter().zip(&b.pictures).enumerate().map(|(i, (a, b))| picture(a, b, t).unwrap_or_else(|| near.pictures[i].clone())).collect();
    }
    if a.positions.len() == b.positions.len() {
        out.positions = a.positions.iter().zip(&b.positions).map(|(a, b)| [len(a[0], b[0], t), len(a[1], b[1], t)]).collect();
    }
    if a.sizes.len() == b.sizes.len() {
        out.sizes = a
            .sizes
            .iter()
            .zip(&b.sizes)
            .enumerate()
            .map(|(i, pair)| match pair {
                (super::background::Size::Lengths(w, h), super::background::Size::Lengths(w2, h2)) => super::background::Size::Lengths(len(*w, *w2, t), len(*h, *h2, t)),
                _ => near.sizes[i],
            })
            .collect();
    }
    out
}

/// The transform `t` of the way between two lists. Lists of the same functions go function by
/// function, with an empty one standing for functions that do nothing; others jump half way.
fn transform(a: &[TransformOp], b: &[TransformOp], t: f32) -> Vec<TransformOp> {
    let idle = |op: &TransformOp| match op {
        TransformOp::Translate(..) => TransformOp::Translate(Len::ZERO, Len::ZERO),
        TransformOp::Scale(..) => TransformOp::Scale(1.0, 1.0),
        TransformOp::Rotate(_) => TransformOp::Rotate(0.0),
        TransformOp::Skew(..) => TransformOp::Skew(0.0, 0.0),
        TransformOp::Matrix(_) => TransformOp::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]),
    };
    let one = |a: &TransformOp, b: &TransformOp| {
        Some(match (a, b) {
            (TransformOp::Translate(x, y), TransformOp::Translate(x2, y2)) => TransformOp::Translate(len(*x, *x2, t), len(*y, *y2, t)),
            (TransformOp::Scale(x, y), TransformOp::Scale(x2, y2)) => TransformOp::Scale(mix(*x, *x2, t), mix(*y, *y2, t)),
            (TransformOp::Rotate(a), TransformOp::Rotate(b)) => TransformOp::Rotate(mix(*a, *b, t)),
            (TransformOp::Skew(x, y), TransformOp::Skew(x2, y2)) => TransformOp::Skew(mix(*x, *x2, t), mix(*y, *y2, t)),
            (TransformOp::Matrix(a), TransformOp::Matrix(b)) => TransformOp::Matrix(std::array::from_fn(|i| mix(a[i], b[i], t))),
            _ => return None,
        })
    };
    // The longer list's extra functions start from, or go to, nothing.
    let count = a.len().max(b.len());
    let pairs: Option<Vec<TransformOp>> = (0..count)
        .map(|i| match (a.get(i), b.get(i)) {
            (Some(a), Some(b)) => one(a, b),
            (Some(a), None) => one(a, &idle(a)),
            (None, Some(b)) => one(&idle(b), b),
            (None, None) => None,
        })
        .collect();
    pairs.unwrap_or_else(|| if t < 0.5 { a.to_vec() } else { b.to_vec() })
}

/// Sets `property` of `out` to `t` of the way from `a`'s to `b`'s.
fn blend(property: &str, out: &mut Style, a: &Style, b: &Style, t: f32) {
    if let (Some(from), Some(to)) = (length_of(property, a), length_of(property, b)) {
        let mut value = len(*from, *to, t);
        if let Len::Fixed { px, pct } = &mut value
            && (property.contains("width") || property.contains("height") || property.starts_with("padding"))
        {
            // A curve that overshoots gives no negative sizes.
            (*px, *pct) = if *pct == 0.0 { (px.max(0.0), 0.0) } else { (*px, *pct) };
        }
        if let Some(slot) = length_mut(property, out) {
            *slot = value;
        }
        let near = if t < 0.5 { a } else { b };
        match property {
            "width" => out.content_widths[0] = near.content_widths[0],
            "min-width" => out.content_widths[1] = near.content_widths[1],
            "max-width" => out.content_widths[2] = near.content_widths[2],
            _ => {}
        }
        return;
    }
    match property {
        "opacity" => out.opacity = mix(a.opacity, b.opacity, t).clamp(0.0, 1.0),
        "transform" => {
            out.translate = [len(a.translate[0], b.translate[0], t), len(a.translate[1], b.translate[1], t)];
            out.transform_ops = transform(&a.transform_ops, &b.transform_ops, t);
            out.holds |= a.holds | b.holds;
        }
        "transform-origin" => out.transform_origin = [len(a.transform_origin[0], b.transform_origin[0], t), len(a.transform_origin[1], b.transform_origin[1], t)],
        "background-color" => {
            out.background = match (a.background, b.background) {
                (None, None) => None,
                (from, to) => Some(colour(from.unwrap_or(CLEAR), to.unwrap_or(CLEAR), t)),
            };
        }
        "background-image" => {
            out.layers = match (&a.layers, &b.layers) {
                (Some(a), Some(b)) if a == b => Some(Rc::clone(a)),
                (Some(a), Some(b)) => Some(Rc::new(layers(a, b, t))),
                (a, b) => if t < 0.5 { a.clone() } else { b.clone() },
            };
            out.background_image = if t < 0.5 { a.background_image.clone() } else { b.background_image.clone() };
        }
        "color" => out.color = colour(a.color, b.color, t),
        "border-color" => out.border_color = std::array::from_fn(|i| colour(a.border_color[i], b.border_color[i], t)),
        "border-width" => out.border = std::array::from_fn(|i| mix(a.border[i], b.border[i], t).max(0.0)),
        "border-radius" => out.radii = std::array::from_fn(|i| len(a.radii[i], b.radii[i], t)),
        "box-shadow" => out.shadows = shadows(&a.shadows, &b.shadows, t),
        "font-size" => out.font_size = mix(a.font_size, b.font_size, t).max(0.0),
        "line-height" => out.line_height = line(a.line_height, b.line_height, t).unwrap_or(if t < 0.5 { a.line_height } else { b.line_height }),
        "letter-spacing" => out.tracking = mix(a.tracking, b.tracking, t),
        "row-gap" => out.row_gap = mix(a.row_gap, b.row_gap, t).max(0.0),
        "column-gap" => out.column_gap = mix(a.column_gap, b.column_gap, t).max(0.0),
        "flex-grow" => out.grow = mix(a.grow, b.grow, t).max(0.0),
        "flex-shrink" => out.shrink = mix(a.shrink, b.shrink, t).max(0.0),
        // Anything between hidden and visible is visible.
        "visibility" => out.visible = if t <= 0.0 { a.visible } else if t >= 1.0 { b.visible } else { a.visible || b.visible },
        "z-index" => out.z_index = match (a.z_index, b.z_index) {
            (Some(a), Some(b)) => Some(mix(a as f32, b as f32, t).round() as i32),
            (a, b) => if t < 0.5 { a } else { b },
        },
        _ => {}
    }
}

/// A time in milliseconds: `0.3s`, `300ms`.
pub fn time(value: &Value) -> Option<f32> {
    let Value::Keyword(text) = value else { return None };
    let text = text.to_ascii_lowercase();
    match text.strip_suffix("ms") {
        Some(ms) => ms.parse().ok(),
        None => text.strip_suffix('s')?.parse::<f32>().ok().map(|s| s * 1000.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn page(html: &str, script: bool) -> crate::Browser {
        let mut browser = crate::Browser::new(crate::BrowserConfig { headless: true, debug: false, enable_javascript: script }).unwrap();
        browser.load_html(html, "https://example.test/motion").await.unwrap();
        browser
    }

    fn colours(browser: &mut crate::Browser) -> Vec<(f32, f32, (u8, u8, u8, u8))> {
        let list = browser.reflow().unwrap();
        list.items()
            .iter()
            .filter_map(|item| match item {
                crate::rendering::DisplayItem::Rectangle { x, width, color, .. } => Some((*x, *width, color.rgba())),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn keyframes_show_the_values_of_the_moment() {
        // Paused half way or at a known part of the way.
        let html = "<html><head><style>body{margin:0} div{position:relative;height:10px;animation:0s linear paused}
            @keyframes move{from{left:0;width:100px}to{left:200px;width:50px}} @keyframes hue{0%,100%{background:#000}50%{background:rgb(200,100,0)}}
            @keyframes grow{to{width:var(--w)}}
            #a{animation:move 10s linear -5s paused;background:#010203} #b{width:10px;animation:hue 8s linear -2s infinite paused}
            #c{--w:80px;width:20px;background:#040506;animation:grow 1s linear -5s forwards paused} #d{width:30px;background:#070809;animation:grow 1s linear -5s paused}
            #e{background:#0a0b0c;animation:move 10s linear -15s 2 alternate paused}
            #f{background:#0d0e0f;width:40px;animation:move 10s linear 5s paused} #g{background:#101112;animation:move 10s steps(2) -6s paused}
        </style></head><body><div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div><div id=f></div><div id=g></div></body></html>";
        let mut browser = page(html, false).await;
        let all = colours(&mut browser);
        let of = |colour: (u8, u8, u8)| all.iter().find(|(_, _, c)| (c.0, c.1, c.2) == colour).map(|(x, w, _)| (*x, *w)).unwrap_or_else(|| panic!("{colour:?} in {all:?}"));
        assert_eq!(of((1, 2, 3)), (100.0, 75.0));
        assert_eq!(of((100, 50, 0)), (0.0, 10.0));
        assert_eq!(of((4, 5, 6)), (0.0, 80.0));
        assert_eq!(of((7, 8, 9)), (0.0, 30.0));
        assert_eq!(of((10, 11, 12)), (100.0, 75.0));
        assert_eq!(of((13, 14, 15)), (0.0, 40.0));
        assert_eq!(of((16, 17, 18)), (100.0, 75.0));
    }

    #[tokio::test]
    async fn an_animation_goes_on_and_stops_asking_for_frames() {
        let html = "<html><head><style>body{margin:0} @keyframes move{to{width:200px}} #a{height:10px;width:100px;background:#010203;animation:move 1.5s linear forwards}</style></head><body><div id=a></div></body></html>";
        let mut browser = page(html, false).await;
        let first = colours(&mut browser)[0].1;
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(browser.pump(), "a step is due");
        let second = colours(&mut browser)[0].1;
        assert!(first < second && second < 200.0, "{first} {second}");
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(browser.pump());
        assert_eq!(colours(&mut browser)[0].1, 200.0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(!browser.pump(), "it is over");
    }

    #[tokio::test]
    async fn a_script_animates_an_element() {
        let html = "<html><head><style>body{margin:0} #a{height:10px;width:100px;background:#010203}</style></head><body><div id=a></div></body></html>";
        let mut browser = page(html, true).await;
        let mut ask = |browser: &mut crate::Browser, script: &str| { browser.evaluate_script(script, "probe").unwrap(); colours(browser)[0].1 };
        assert_eq!(ask(&mut browser, "var one = a.animate([{ width: '100px' }, { width: '300px' }], 1000); one.pause(); one.currentTime = 500; one.onfinish = function () { a.title = 'over'; }; one.finished.then(function () { a.lang = 'ko'; });"), 200.0);
        assert_eq!(ask(&mut browser, "one.effect.updateTiming({ direction: 'reverse', easing: 'steps(2, end)' }); one.currentTime = 100"), 200.0);
        // `1 - 0.1` is in the second of the two steps; a list of values means the same frames.
        assert_eq!(ask(&mut browser, "one.effect.updateTiming({ direction: 'normal', easing: 'linear' }); one.effect.setKeyframes({ width: ['0px', '50px', '100px'], offset: [0, 0.2] }); one.currentTime = 200"), 50.0);
        assert_eq!(ask(&mut browser, "one.finish()"), 100.0);
        browser.pump();
        assert_eq!(ask(&mut browser, "a.style.width = a.title === 'over' && a.lang === 'ko' && a.getAnimations().length === 0 ? '110px' : '90px'"), 110.0);
        let started = ask(&mut browser, "var two = a.animate({ width: '40px' }, { duration: 60, fill: 'forwards' }); a.dataset.n = two.playState + a.getAnimations().length");
        assert!((40.0..=110.0).contains(&started), "{started}");
        std::thread::sleep(std::time::Duration::from_millis(80));
        browser.pump();
        assert_eq!(colours(&mut browser)[0].1, 40.0);
        std::thread::sleep(std::time::Duration::from_millis(20));
        browser.pump();
        assert_eq!(ask(&mut browser, "two.cancel(); if (a.dataset.n !== 'running1' || two.playState !== 'idle') a.style.width = '1px'"), 110.0);
    }

    #[tokio::test]
    async fn a_transition_goes_from_what_was_shown() {
        let html = "<html><head><style>body{margin:0} #a{height:10px;width:100px;background:#010203;transition:width .3s linear} #a.wide{width:200px} #b{height:10px;width:10px;background:#040506}</style></head>
            <body><div id=a></div><div id=b></div></body></html>";
        let mut browser = page(html, true).await;
        assert_eq!(colours(&mut browser)[0].1, 100.0);
        browser.evaluate_script("document.getElementById('a').className = 'wide'; document.getElementById('b').style.width = '20px';", "probe").unwrap();
        let shown = colours(&mut browser);
        assert!(shown[0].1 < 150.0 && shown[1].1 == 20.0, "{shown:?}");
        std::thread::sleep(std::time::Duration::from_millis(100));
        browser.pump();
        let middle = colours(&mut browser)[0].1;
        assert!(middle > 110.0 && middle < 200.0, "{middle}");
        // Turned round, it goes back from where it is.
        browser.evaluate_script("document.getElementById('a').className = '';", "probe").unwrap();
        let back = colours(&mut browser)[0].1;
        assert!(back <= middle + 60.0 && back > 100.0, "{back} after {middle}");
        std::thread::sleep(std::time::Duration::from_millis(330));
        browser.pump();
        assert_eq!(colours(&mut browser)[0].1, 100.0);
    }

    #[test]
    fn easings_and_transforms_meet_their_ends() {
        for easing in [Easing::Linear, Easing::EASE, Easing::Cubic(0.42, 0.0, 0.58, 1.0)] {
            assert_eq!((easing.at(0.0), easing.at(1.0)), (0.0, 1.0));
        }
        assert!((Easing::Cubic(0.42, 0.0, 0.58, 1.0).at(0.5) - 0.5).abs() < 0.001);
        assert_eq!(Easing::Steps(4, false).at(0.3), 0.25);
        assert_eq!(Easing::Steps(4, true).at(0.3), 0.5);
        let turn = |angle: f32| vec![TransformOp::Translate(Len::ZERO, Len::px(10.0 * angle)), TransformOp::Rotate(angle)];
        assert_eq!(transform(&turn(0.0), &turn(1.0), 0.5), turn(0.5));
        assert_eq!(transform(&[], &[TransformOp::Scale(3.0, 1.0)], 0.5), vec![TransformOp::Scale(2.0, 1.0)]);
    }
}
