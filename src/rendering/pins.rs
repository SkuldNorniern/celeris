//! Boxes that keep their place on screen while the document scrolls (`position: fixed` and
//! `sticky`). A layout records which part of the display list each one is; a scroll moves those
//! parts, so it needs no layout.

use std::collections::HashSet;
use std::ops::Range;

use super::{DisplayItem, DisplayList, ElementIndex, transform};

/// The insets a sticky box keeps from the top and bottom of what scrolls.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Insets {
    pub top: Option<f32>,
    pub bottom: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum PinKind {
    Fixed,
    /// `y` and `height` are the box in the page unmoved; it stays inside `within` (top, bottom).
    Sticky { insets: Insets, y: f32, height: f32, within: (f32, f32) },
}

/// The parts of a display list that belong to one pinned box.
#[derive(Debug, Clone)]
pub(crate) struct Pin {
    pub kind: PinKind,
    items: Range<usize>,
    hits: Range<usize>,
    boxes: Range<usize>,
    containers: Range<usize>,
    runs: Range<usize>,
    inline: Range<usize>,
    /// How far the parts are moved now.
    moved: (f32, f32),
}

/// How far a sticky box at `y` moves to keep its insets in the visible span `view`.
pub(crate) fn sticky_shift(insets: Insets, y: f32, height: f32, within: (f32, f32), view: (f32, f32)) -> f32 {
    if let Some(top) = insets.top {
        let wanted = view.0 + top - y;
        if wanted > 0.0 {
            return wanted.min((within.1 - y - height).max(0.0));
        }
    }
    if let Some(bottom) = insets.bottom {
        let wanted = view.1 - bottom - (y + height);
        if wanted < 0.0 {
            return wanted.max((within.0 - y).min(0.0));
        }
    }
    0.0
}

impl Pin {
    fn shift(&self, scroll: (f32, f32), height: f32) -> (f32, f32) {
        match self.kind {
            PinKind::Fixed => scroll,
            PinKind::Sticky { insets, y, height: own, within } => (0.0, sticky_shift(insets, y, own, within, (scroll.1, scroll.1 + height))),
        }
    }

    fn scaled(&self, factor: f32) -> Self {
        let mut pin = self.clone();
        if let PinKind::Sticky { insets, y, height, within } = &mut pin.kind {
            insets.top = insets.top.map(|v| v * factor);
            insets.bottom = insets.bottom.map(|v| v * factor);
            *y *= factor;
            *height *= factor;
            *within = (within.0 * factor, within.1 * factor);
        }
        pin
    }
}

/// Where a pinned box starts in the list, kept until its content is added.
pub(crate) struct PinStart {
    kind: PinKind,
    at: [usize; 6],
}

impl DisplayList {
    /// Starts a pinned box, unless it is inside another one or a transformed group: it moves with those.
    pub(crate) fn start_pin(&mut self, kind: PinKind) -> Option<PinStart> {
        if self.pinning || !self.transforms.is_empty() {
            return None;
        }
        self.pinning = true;
        self.in_fixed = kind == PinKind::Fixed;
        Some(PinStart { kind, at: self.ends() })
    }

    pub(crate) fn end_pin(&mut self, start: PinStart) {
        self.pinning = false;
        self.in_fixed = false;
        let (from, to) = (start.at, self.ends());
        self.pins.push(Pin {
            kind: start.kind,
            items: from[0]..to[0],
            hits: from[1]..to[1],
            boxes: from[2]..to[2],
            containers: from[3]..to[3],
            runs: from[4]..to[4],
            inline: from[5]..to[5],
            moved: (0.0, 0.0),
        });
    }

    fn ends(&self) -> [usize; 6] {
        [self.items.len(), self.hits.len(), self.boxes.len(), self.containers.len(), self.text_runs.len(), self.inline.len()]
    }

    /// Puts items under everything else.
    pub(crate) fn insert_under(&mut self, under: Vec<DisplayItem>) {
        for pin in &mut self.pins {
            pin.items = pin.items.start + under.len()..pin.items.end + under.len();
        }
        self.items.splice(0..0, under);
    }

    /// Removes the hit regions of nodes for which `drop_node` is true.
    pub(crate) fn drop_hits(&mut self, mut drop_node: impl FnMut(usize) -> bool) {
        // The regions kept before each index, so the pinned parts still cover theirs.
        let mut kept = Vec::with_capacity(self.hits.len() + 1);
        let mut count = 0;
        self.hits.retain(|hit| {
            kept.push(count);
            let keep = !drop_node(hit.node);
            count += keep as usize;
            keep
        });
        kept.push(count);
        for pin in &mut self.pins {
            pin.hits = kept[pin.hits.start]..kept[pin.hits.end];
        }
    }

    pub(crate) fn scaled_pins(&self, factor: f32) -> Vec<Pin> {
        self.pins.iter().map(|pin| pin.scaled(factor)).collect()
    }

    /// Moves the pinned boxes to their places for the scroll offset in a viewport of `height`,
    /// and their entries of `index` (the box of each element) with them.
    pub(crate) fn place_pins(&mut self, scroll: (f32, f32), height: f32, index: &mut ElementIndex) {
        let mut pins = std::mem::take(&mut self.pins);
        for pin in &mut pins {
            let to = pin.shift(scroll, height);
            let (dx, dy) = (to.0 - pin.moved.0, to.1 - pin.moved.1);
            if (dx, dy) == (0.0, 0.0) {
                continue;
            }
            pin.moved = to;
            self.move_pin(pin, dx, dy, index);
        }
        self.pins = pins;
    }

    fn move_pin(&mut self, pin: &Pin, dx: f32, dy: f32, index: &mut ElementIndex) {
        // Inside a transformed group the coordinates stay and the group's matrix moves.
        let mut depth = 0;
        for item in &mut self.items[pin.items.clone()] {
            match item {
                DisplayItem::PushTransform { matrix } => {
                    if depth == 0 {
                        *matrix = transform::mul(transform::translation(dx, dy), *matrix);
                    }
                    depth += 1;
                }
                DisplayItem::PopTransform => depth -= 1,
                item if depth == 0 => super::flow::shift(item, dx, dy),
                _ => {}
            }
        }
        for hit in &mut self.hits[pin.hits.clone()] {
            match &mut hit.transform {
                Some(matrix) => *matrix = transform::mul(transform::translation(dx, dy), *matrix),
                None => {
                    hit.x += dx;
                    hit.y += dy;
                }
            }
        }
        for (run, matrix) in self.text_runs[pin.runs.clone()].iter_mut().zip(&mut self.run_transforms[pin.runs.clone()]) {
            match matrix {
                Some(matrix) => *matrix = transform::mul(transform::translation(dx, dy), *matrix),
                None => {
                    run.x += dx;
                    run.y += dy;
                    run.boundaries.iter_mut().for_each(|x| *x += dx);
                }
            }
        }
        for container in &mut self.containers[pin.containers.clone()] {
            container.x += dx;
            container.y += dy;
        }
        let parts = [(&mut self.boxes[pin.boxes.clone()], &mut index.boxes), (&mut self.inline[pin.inline.clone()], &mut index.inline)];
        for (parts, index) in parts {
            let mut seen = HashSet::new();
            for (node, rect) in parts {
                rect[0] += dx;
                rect[1] += dy;
                if seen.insert(*node) && let Some(rect) = index.get_mut(node) {
                    rect[0] += dx;
                    rect[1] += dy;
                }
            }
        }
    }

    /// How far down the page's boxes reach, without the fixed ones and what overflow clips away.
    pub fn height(&self) -> f32 {
        self.extent
    }

    pub(crate) fn reach(&mut self, x: f32, y: f32, width: f32, height: f32) {
        if self.in_fixed {
            return;
        }
        let [_, y, _, height] = match self.transforms.last() {
            Some(matrix) => transform::bounds(*matrix, [x, y, width, height]),
            None => [x, y, width, height],
        };
        let bottom = self.hit_clip.map_or(y + height, |(_, top, _, clip)| (y + height).min(top + clip));
        self.extent = self.extent.max(bottom);
    }
}
