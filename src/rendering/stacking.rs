//! Painting laid-out boxes in CSS stacking order. A stacking context paints its own box, then
//! its descendants with a negative `z-index`, its content in the flow, and the positioned
//! descendants from level 0 up. Those may sit any number of boxes below it: each carries the
//! `overflow` of the boxes between.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use super::flow::{Frag, clip_box, shift};
use super::pins::{PinKind, sticky_shift};
use super::{DisplayItem, DisplayList};
use crate::dom::Node;

/// Paints `frag`, the root box of a layout of `root`.
pub(super) fn paint(root: &Node, frag: &Frag, list: &mut DisplayList) {
    Painter { root, order: OnceCell::new() }.context(frag, 0.0, 0.0, list);
}

/// The `overflow` of one box that hides what is in it.
struct Cut {
    area: [f32; 4],
    radii: [f32; 4],
    /// Whether the box scrolls or clips by itself rather than for the window.
    port: bool,
    outer: Option<usize>,
}

/// A box painted out of its place in the flow, by the context it belongs to.
struct Layer<'f> {
    frag: &'f Frag,
    /// Where the box it is placed in stands.
    at: (f32, f32),
    within: (f32, f32),
    cut: Option<usize>,
}

impl Layer<'_> {
    fn meets(&self, other: &Layer) -> bool {
        let (x, y) = (self.at.0 + self.frag.x, self.at.1 + self.frag.y);
        let (ox, oy) = (other.at.0 + other.frag.x, other.at.1 + other.frag.y);
        x < ox + other.frag.w && ox < x + self.frag.w && y < oy + other.frag.h && oy < y + self.frag.h
    }
}

/// What a context paints around its content in the flow.
#[derive(Default)]
struct Layers<'f> {
    cuts: Vec<Cut>,
    layers: Vec<Layer<'f>>,
    /// Boxes at level 0 that stay in the flow as long as nothing before them lies there.
    level: Vec<Layer<'f>>,
}

struct Painter<'a> {
    root: &'a Node,
    /// The place of each element in the document, once two boxes share a level.
    order: OnceCell<HashMap<usize, u32>>,
}

/// Boxes compared with each other at most: beyond it they stay in the flow.
const MAX_MEETINGS: usize = 1 << 20;

fn is_context(frag: &Frag) -> bool {
    frag.stacked || frag.isolated || frag.fixed || frag.sticky.is_some() || frag.transform.is_some() || frag.fade.is_some() || frag.shape.is_some()
}

/// The vertical extent a sticky box inside `frag` keeps to.
fn within(frag: &Frag, y: f32) -> (f32, f32) {
    let reach = match frag.scroll_extent {
        Some(_) => frag.children.iter().map(|c| c.y + c.h).fold(frag.h, f32::max),
        None => frag.h,
    };
    (y, y + reach)
}

fn collect<'f>(frag: &'f Frag, x: f32, y: f32, cut: Option<usize>, out: &mut Layers<'f>) {
    crate::stack::grow(|| {
        let own = match frag.clip {
            Some([cx, cy, cw, ch]) => {
                out.cuts.push(Cut { area: [x + cx, y + cy, cw, ch], radii: frag.clip_radii, port: !frag.viewport_clip, outer: cut });
                Some(out.cuts.len() - 1)
            }
            None => cut,
        };
        let within = within(frag, y);
        for child in frag.children.iter() {
            let layer = Layer { frag: child, at: (x, y), within, cut: own };
            let context = is_context(child);
            if child.stacked {
                out.layers.push(layer);
            } else if context || child.positioned {
                out.level.push(layer);
            }
            if !context {
                collect(child, x + child.x, y + child.y, own, out);
            }
        }
        for overlay in frag.overlays.iter().filter(|overlay| overlay.spot.is_none()) {
            let cut = if overlay.contained && !frag.viewport_clip { own } else { cut };
            out.layers.push(Layer { frag: overlay, at: (x, y), within, cut });
            if !is_context(overlay) {
                collect(overlay, x + overlay.x, y + overlay.y, cut, out);
            }
        }
    });
}

impl Painter<'_> {
    fn order(&self, frag: &Frag) -> u32 {
        let order = self.order.get_or_init(|| {
            let mut order = HashMap::new();
            let mut open = vec![self.root];
            while let Some(node) = open.pop() {
                order.insert(node.id(), order.len() as u32);
                open.extend(node.children().iter().rev());
            }
            order
        });
        frag.element.and_then(|element| order.get(&element).copied()).unwrap_or(u32::MAX)
    }

    /// The layers of the context `frag` in paint order, and those among them the flow leaves out.
    fn layers<'f>(&self, frag: &'f Frag, x: f32, y: f32) -> (Vec<Cut>, Vec<Layer<'f>>, HashSet<*const Frag>) {
        let mut found = Layers::default();
        collect(frag, x, y, None, &mut found);
        let Layers { cuts, mut layers, level } = found;
        let mut lifted = HashSet::new();
        let ground: Vec<usize> = (0..layers.len()).filter(|i| layers[*i].frag.z_index == 0).collect();
        if !ground.is_empty() && !level.is_empty() && ground.len().saturating_mul(level.len()) <= MAX_MEETINGS {
            for layer in level {
                let covered = ground.iter().map(|i| &layers[*i]).any(|below| below.meets(&layer) && self.order(below.frag) < self.order(layer.frag));
                if covered {
                    lifted.insert(std::ptr::from_ref(layer.frag));
                    layers.push(layer);
                }
            }
        }
        if layers.len() > 1 {
            layers.sort_by_cached_key(|layer| (layer.frag.z_index, self.order(layer.frag)));
        }
        (cuts, layers, lifted)
    }

    fn context(&self, frag: &Frag, ox: f32, oy: f32, list: &mut DisplayList) {
        let (x, mut y) = (ox + frag.x, oy + frag.y);
        let mut pin = None;
        if frag.fixed {
            pin = list.start_pin(PinKind::Fixed);
        } else if let Some(insets) = frag.sticky {
            match list.port {
                // Inside an overflow container the layout knows how far that is scrolled.
                Some(port) => y += sticky_shift(insets, y, frag.h, list.within, port),
                None => pin = list.start_pin(PinKind::Sticky { insets, y, height: frag.h, within: list.within }),
            }
        }
        // The box's transform, moved from its own corner to the layout's origin, opens a group that
        // holds the box, its content and its positioned descendants.
        if let Some(m) = frag.transform {
            use crate::rendering::transform::{mul, translation};
            let matrix = mul(translation(x, y), mul(m, translation(-x, -y)));
            if frag.element.is_some() {
                list.reach(x, y, frag.w, frag.h);
            }
            list.add_item(DisplayItem::PushTransform { matrix });
        }
        if let Some(opacity) = frag.fade {
            list.add_item(DisplayItem::PushOpacity { opacity });
        }
        if let Some(shape) = &frag.shape {
            let mut shape = shape.clone();
            shift(&mut shape, x, y);
            list.add_item(shape);
        }
        let (cuts, layers, lifted) = self.layers(frag, x, y);
        let split = layers.partition_point(|layer| layer.frag.z_index < 0);
        self.own(frag, x, y, list);
        self.stack(&layers[..split], &cuts, &lifted, list);
        self.content(frag, x, y, &lifted, list);
        self.stack(&layers[split..], &cuts, &lifted, list);
        if frag.shape.is_some() {
            list.add_item(DisplayItem::Unclip);
        }
        if frag.fade.is_some() {
            list.add_item(DisplayItem::PopOpacity);
        }
        if frag.transform.is_some() {
            list.add_item(DisplayItem::PopTransform);
        }
        if let Some(pin) = pin {
            list.end_pin(pin);
        }
    }

    /// Paints layers in their order, each inside the overflow of the boxes it is in.
    fn stack(&self, layers: &[Layer], cuts: &[Cut], lifted: &HashSet<*const Frag>, list: &mut DisplayList) {
        let (hit_clip, port) = (list.hit_clip, list.port);
        let (mut open, mut depth) = (None, 0);
        for layer in layers {
            if layer.cut != open {
                (0..depth).for_each(|_| list.add_item(DisplayItem::Unclip));
                (list.hit_clip, list.port) = (hit_clip, port);
                let mut around: Vec<&Cut> = std::iter::successors(layer.cut, |cut| cuts[*cut].outer).map(|cut| &cuts[cut]).collect();
                around.reverse();
                around.iter().for_each(|cut| cut.open(list));
                (open, depth) = (layer.cut, around.len());
            }
            list.within = layer.within;
            self.place(layer.frag, layer.at.0, layer.at.1, lifted, list);
        }
        (0..depth).for_each(|_| list.add_item(DisplayItem::Unclip));
        (list.hit_clip, list.port) = (hit_clip, port);
    }

    fn place(&self, frag: &Frag, ox: f32, oy: f32, lifted: &HashSet<*const Frag>, list: &mut DisplayList) {
        crate::stack::grow(|| {
            if is_context(frag) {
                self.context(frag, ox, oy, list);
            } else {
                let (x, y) = (ox + frag.x, oy + frag.y);
                self.own(frag, x, y, list);
                self.content(frag, x, y, lifted, list);
            }
        });
    }

    /// The box itself: its background and borders, and its place on the page.
    fn own(&self, frag: &Frag, x: f32, y: f32, list: &mut DisplayList) {
        if frag.element.is_some() && frag.transform.is_none() {
            list.reach(x, y, frag.w, frag.h);
        }
        for item in &frag.decoration {
            let mut item = item.clone();
            shift(&mut item, x, y);
            list.add_item(item);
        }
        if let Some(element) = frag.element {
            list.add_box(element, x, y, frag.w, frag.h);
            if let Some(edges) = &frag.edges {
                list.edges.insert(element, **edges);
            }
        }
        if let Some(node) = frag.node {
            list.add_hit(node, x, y, frag.w, frag.h);
        }
        // The overflow of the root and the body is the window's.
        if let (Some(extent), Some(element), false) = (frag.scroll_extent, frag.element, frag.viewport_clip) {
            list.add_container(element, x, y, frag.w, frag.h, extent);
        }
    }

    /// The content in the flow, inside the box's overflow.
    fn content(&self, frag: &Frag, x: f32, y: f32, lifted: &HashSet<*const Frag>, list: &mut DisplayList) {
        let (hit_clip, port) = (list.hit_clip, list.port);
        if let Some([cx, cy, cw, ch]) = frag.clip {
            Cut { area: [x + cx, y + cy, cw, ch], radii: frag.clip_radii, port: !frag.viewport_clip, outer: None }.open(list);
        }
        for item in &frag.items {
            let mut item = item.clone();
            shift(&mut item, x, y);
            list.add_item(item);
        }
        for run in &frag.text_runs {
            let mut run = run.clone();
            run.x += x;
            run.y += y;
            for boundary in run.boundaries.iter_mut() {
                *boundary += x;
            }
            list.add_text_run(run);
        }
        if let Some(href) = &frag.href {
            list.add_item(DisplayItem::Link { href: href.clone(), x, y, width: frag.w, height: frag.h });
        }
        for (node, [rx, ry, rw, rh]) in &frag.regions {
            list.add_hit(*node, x + rx, y + ry, *rw, *rh);
            list.add_inline(*node, x + rx, y + ry, *rw, *rh);
        }
        let within = within(frag, y);
        for child in frag.children.iter().filter(|child| !child.stacked && !lifted.contains(&std::ptr::from_ref(*child))) {
            list.within = within;
            self.place(child, x, y, lifted, list);
        }
        if frag.clip.is_some() {
            list.add_item(DisplayItem::Unclip);
        }
        (list.hit_clip, list.port) = (hit_clip, port);
    }
}

impl Cut {
    fn open(&self, list: &mut DisplayList) {
        let [x, y, w, h] = self.area;
        list.set_hit_clip(x, y, w, h);
        if self.port {
            list.port = Some((y, y + h));
        }
        list.add_item(clip_box(x, y, w, h, self.radii));
    }
}
