//! Coverage of filled shapes: exact across a pixel, sixteen steps down it.

use super::Matrix;

/// Lines through `points`, joined end to start when `closed`.
#[derive(Clone, Debug, Default)]
pub(super) struct Poly {
    pub points: Vec<[f32; 2]>,
    pub closed: bool,
}

/// Pixels from (`x0`, `y0`) up to (`x1`, `y1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Area {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Area {
    pub fn is_empty(self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    pub fn width(self) -> usize {
        (self.x1 - self.x0).max(0) as usize
    }

    pub fn meet(self, other: Self) -> Self {
        Self { x0: self.x0.max(other.x0), y0: self.y0.max(other.y0), x1: self.x1.min(other.x1), y1: self.y1.min(other.y1) }
    }
}

const STEPS: i32 = 16;
/// Crossings one shape may take. A page's own script could ask for days of them.
const MOST_CROSSINGS: i64 = 60_000_000;
/// Points further out than this are pulled in.
const FAR: f32 = 1.0e6;

pub(super) fn apply(m: &Matrix, [x, y]: [f32; 2]) -> [f32; 2] {
    [m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]]
}

pub(super) fn inverse(m: &Matrix) -> Option<Matrix> {
    let det = f64::from(m[0]) * f64::from(m[3]) - f64::from(m[1]) * f64::from(m[2]);
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let [a, b, c, d, e, f] = m.map(f64::from);
    Some([d / det, -b / det, -c / det, a / det, (c * f - d * e) / det, (b * e - a * f) / det].map(|n| n as f32))
}

/// A path as lines, moved by `m`. See [`Outline`](super::Outline) for its numbers.
pub(super) fn flatten(path: &[f32], m: &Matrix) -> Vec<Poly> {
    let mut out: Vec<Poly> = Vec::new();
    let mut open = Poly::default();
    let mut at = 0;
    let near = |p: [f32; 2]| p.map(|n| if n.is_finite() { n.clamp(-FAR, FAR) } else { 0.0 });
    let point = |i: usize| path.get(i..i + 2).map(|p| near(apply(m, [p[0], p[1]])));
    while let Some(kind) = path.get(at) {
        let kind = *kind as u32;
        let last = open.points.last().copied();
        match kind {
            0 => {
                let Some(p) = point(at + 1) else { break };
                if open.points.len() > 1 {
                    out.push(std::mem::take(&mut open));
                }
                open.points.clear();
                open.points.push(p);
                at += 3;
            }
            1 => {
                let Some(p) = point(at + 1) else { break };
                open.points.push(p);
                at += 3;
            }
            2 => {
                let (Some(c), Some(p)) = (point(at + 1), point(at + 3)) else { break };
                let s = last.unwrap_or(c);
                let bend = (s[0] - 2.0 * c[0] + p[0]).hypot(s[1] - 2.0 * c[1] + p[1]);
                let n = (bend * 1.25).sqrt().ceil().clamp(1.0, 200.0) as u32;
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let u = 1.0 - t;
                    open.points.push([0, 1].map(|k| u * u * s[k] + 2.0 * u * t * c[k] + t * t * p[k]));
                }
                at += 5;
            }
            3 => {
                let (Some(c), Some(d), Some(p)) = (point(at + 1), point(at + 3), point(at + 5)) else { break };
                let s = last.unwrap_or(c);
                let bend = (s[0] - 2.0 * c[0] + d[0]).hypot(s[1] - 2.0 * c[1] + d[1]).max((c[0] - 2.0 * d[0] + p[0]).hypot(c[1] - 2.0 * d[1] + p[1]));
                let n = (bend * 3.75).sqrt().ceil().clamp(1.0, 300.0) as u32;
                for i in 1..=n {
                    let t = i as f32 / n as f32;
                    let u = 1.0 - t;
                    open.points.push([0, 1].map(|k| u * u * u * s[k] + 3.0 * u * u * t * c[k] + 3.0 * u * t * t * d[k] + t * t * t * p[k]));
                }
                at += 7;
            }
            _ => {
                if let Some(first) = open.points.first().copied() {
                    if open.points.len() > 1 {
                        open.closed = true;
                        out.push(std::mem::take(&mut open));
                    }
                    open = Poly { points: vec![first], closed: false };
                }
                at += 1;
            }
        }
    }
    if open.points.len() > 1 {
        out.push(open);
    }
    out
}

struct Edge {
    top: i32,
    bottom: i32,
    x: f64,
    slope: f64,
    turn: i32,
}

fn edges(polys: &[Poly], area: Area) -> Vec<Edge> {
    let mut out = Vec::new();
    let steps = f64::from(STEPS);
    for poly in polys {
        let n = poly.points.len();
        for i in 0..n {
            let (a, b) = (poly.points[i], poly.points[(i + 1) % n]);
            let (a, b, turn) = if a[1] <= b[1] { (a, b, 1) } else { (b, a, -1) };
            let [ax, ay] = a.map(f64::from);
            let [bx, by] = b.map(f64::from);
            let top = ((ay * steps - 0.5).ceil() as i32).max(area.y0 * STEPS);
            let bottom = ((by * steps - 0.5).ceil() as i32).min(area.y1 * STEPS);
            if top < bottom {
                let slope = (bx - ax) / (by - ay);
                out.push(Edge { top, bottom, x: ax - slope * ay, slope, turn });
            }
        }
    }
    out.sort_unstable_by_key(|edge| edge.top);
    out
}

/// Calls `row` with a line, its first pixel and the share of each pixel the shape covers, for each
/// line of `area` it touches.
pub(super) fn fill(polys: &[Poly], even_odd: bool, area: Area, mut row: impl FnMut(i32, i32, &[f32])) {
    if area.is_empty() {
        return;
    }
    let edges = edges(polys, area);
    let work: i64 = edges.iter().map(|edge| i64::from(edge.bottom - edge.top)).sum();
    if work > MOST_CROSSINGS {
        return;
    }
    let width = area.width();
    let mut change = vec![0.0f32; width + 2];
    let mut line = vec![0.0f32; width];
    let mut active: Vec<usize> = Vec::new();
    let mut crossings: Vec<(f64, i32)> = Vec::new();
    let mut next = 0;
    let mut step = edges.first().map_or(0, |edge| edge.top);
    let share = 1.0 / STEPS as f32;
    while next < edges.len() || !active.is_empty() {
        if active.is_empty() && next < edges.len() {
            step = step.max(edges[next].top);
        }
        let y = step.div_euclid(STEPS);
        let (mut lo, mut hi) = (width, 0usize);
        while step < (y + 1) * STEPS {
            while next < edges.len() && edges[next].top <= step {
                active.push(next);
                next += 1;
            }
            active.retain(|&i| edges[i].bottom > step);
            let level = (f64::from(step) + 0.5) / f64::from(STEPS);
            step += 1;
            if active.is_empty() {
                continue;
            }
            crossings.clear();
            crossings.extend(active.iter().map(|&i| ((edges[i].x + edges[i].slope * level - f64::from(area.x0)).clamp(0.0, width as f64), edges[i].turn)));
            crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
            let mut wound = 0;
            for pair in crossings.windows(2) {
                wound += pair[0].1;
                let inside = if even_odd { wound & 1 != 0 } else { wound != 0 };
                if !inside || pair[1].0 <= pair[0].0 {
                    continue;
                }
                for (x, share) in [(pair[0].0, share), (pair[1].0, -share)] {
                    let i = x as usize;
                    let part = (x - i as f64) as f32;
                    change[i] += share * (1.0 - part);
                    change[i + 1] += share * part;
                }
                lo = lo.min(pair[0].0 as usize);
                hi = hi.max((pair[1].0.ceil() as usize).min(width));
            }
        }
        if lo < hi {
            let mut sum = 0.0f32;
            for x in lo..hi {
                sum += change[x];
                line[x] = if sum > 0.998 { 1.0 } else if sum < 0.002 { 0.0 } else { sum };
            }
            change[lo..(hi + 2).min(width + 2)].fill(0.0);
            row(y, area.x0 + lo as i32, &line[lo..hi]);
        }
    }
}

/// Whether the shape is around `point`.
pub(super) fn holds(polys: &[Poly], even_odd: bool, [x, y]: [f32; 2]) -> bool {
    let mut wound = 0;
    for poly in polys {
        let n = poly.points.len();
        for i in 0..n {
            let (a, b) = (poly.points[i], poly.points[(i + 1) % n]);
            if (a[1] <= y) != (b[1] <= y) && a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]) > x {
                wound += if b[1] > a[1] { 1 } else { -1 };
            }
            // The outline itself counts as inside.
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let long = dx.hypot(dy);
            if long > 0.0 && ((x - a[0]) * dy - (y - a[1]) * dx).abs() / long < 1e-3 && (x - a[0]) * dx + (y - a[1]) * dy >= -1e-3 && (x - b[0]) * dx + (y - b[1]) * dy <= 1e-3 {
                return true;
            }
        }
    }
    if even_odd { wound & 1 != 0 } else { wound != 0 }
}
