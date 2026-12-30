//! Lines with a width, as shapes to fill.

use super::raster::Poly;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Join {
    Miter,
    Round,
    Bevel,
}

#[derive(Clone, Debug)]
pub(super) struct Pen<'a> {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    pub miter: f32,
    pub dash: &'a [f32],
    pub offset: f32,
    /// How many pixels one unit takes, for round parts to be smooth.
    pub scale: f32,
}

/// Dashes one stroke may have; a line with more is drawn whole.
const MOST_DASHES: f32 = 100_000.0;

/// The pieces of the stroke, all turning the same way so a non-zero fill joins them.
pub(super) fn stroke(polys: &[Poly], pen: &Pen) -> Vec<Poly> {
    let mut out = Vec::new();
    let period: f32 = pen.dash.iter().sum();
    for poly in polys {
        let mut points: Vec<[f32; 2]> = Vec::with_capacity(poly.points.len() + 1);
        for p in &poly.points {
            if points.last().is_none_or(|last| (last[0] - p[0]).hypot(last[1] - p[1]) > 1e-6) {
                points.push(*p);
            }
        }
        let mut closed = poly.closed;
        if closed && points.len() > 1 && points.first() == points.last() {
            points.pop();
        }
        if points.len() < 2 {
            // A line without a length shows only its caps.
            if let Some(p) = points.first() {
                dot(*p, pen, &mut out);
            }
            continue;
        }
        if points.len() < 3 {
            closed = false;
            if poly.closed {
                points.push(points[0]);
            }
        }
        let long: f32 = points.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
        if period > 0.0 && period.is_finite() && long / period * (pen.dash.len() as f32) < MOST_DASHES {
            if closed {
                points.push(points[0]);
            }
            for piece in dashes(&points, pen, period) {
                match piece.as_slice() {
                    [p] => dot(*p, pen, &mut out),
                    piece => line(piece, false, pen, &mut out),
                }
            }
        } else {
            line(&points, closed, pen, &mut out);
        }
    }
    out
}

fn dashes(points: &[[f32; 2]], pen: &Pen, period: f32) -> Vec<Vec<[f32; 2]>> {
    let mut out = Vec::new();
    let mut left = pen.offset.rem_euclid(period);
    let mut at = 0;
    while left >= pen.dash[at] {
        left -= pen.dash[at];
        at = (at + 1) % pen.dash.len();
    }
    let mut room = pen.dash[at] - left;
    let mut open: Vec<[f32; 2]> = if at % 2 == 0 { vec![points[0]] } else { Vec::new() };
    for pair in points.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let long = (b[0] - a[0]).hypot(b[1] - a[1]);
        let mut done = 0.0;
        while long - done > room {
            done += room;
            let p = [0, 1].map(|k| a[k] + (b[k] - a[k]) * done / long);
            if at % 2 == 0 {
                if open.last() != Some(&p) {
                    open.push(p);
                }
                out.push(std::mem::take(&mut open));
            } else {
                open = vec![p];
            }
            at = (at + 1) % pen.dash.len();
            room = pen.dash[at];
        }
        room -= long - done;
        if at % 2 == 0 {
            open.push(b);
        }
    }
    if open.len() > 1 {
        out.push(open);
    }
    out
}

fn dot(p: [f32; 2], pen: &Pen, out: &mut Vec<Poly>) {
    let h = pen.width / 2.0;
    match pen.cap {
        Cap::Butt => {}
        Cap::Round => circle(p, pen, out),
        Cap::Square => add(vec![[p[0] - h, p[1] - h], [p[0] + h, p[1] - h], [p[0] + h, p[1] + h], [p[0] - h, p[1] + h]], out),
    }
}

fn circle([x, y]: [f32; 2], pen: &Pen, out: &mut Vec<Poly>) {
    let r = pen.width / 2.0;
    let n = ((r * pen.scale).sqrt() * 5.0).ceil().clamp(8.0, 96.0) as u32;
    add((0..n).map(|i| (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos()).map(|(s, c)| [x + r * c, y + r * s]).collect(), out);
}

fn add(mut points: Vec<[f32; 2]>, out: &mut Vec<Poly>) {
    let n = points.len();
    let turn: f32 = (0..n).map(|i| (points[i], points[(i + 1) % n])).map(|(a, b)| (a[0] - points[0][0]) * (b[1] - points[0][1]) - (b[0] - points[0][0]) * (a[1] - points[0][1])).sum();
    if turn < 0.0 {
        points.reverse();
    }
    out.push(Poly { points, closed: true });
}

fn line(points: &[[f32; 2]], closed: bool, pen: &Pen, out: &mut Vec<Poly>) {
    let h = pen.width / 2.0;
    let n = points.len();
    let count = if closed { n } else { n - 1 };
    let along = |i: usize| {
        let (a, b) = (points[i % n], points[(i + 1) % n]);
        let long = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
        [(b[0] - a[0]) / long, (b[1] - a[1]) / long]
    };
    for i in 0..count {
        let (mut a, mut b) = (points[i], points[(i + 1) % n]);
        let d = along(i);
        if pen.cap == Cap::Square && !closed {
            if i == 0 {
                a = [a[0] - d[0] * h, a[1] - d[1] * h];
            }
            if i + 1 == count {
                b = [b[0] + d[0] * h, b[1] + d[1] * h];
            }
        }
        let side = [-d[1] * h, d[0] * h];
        add(vec![[a[0] + side[0], a[1] + side[1]], [b[0] + side[0], b[1] + side[1]], [b[0] - side[0], b[1] - side[1]], [a[0] - side[0], a[1] - side[1]]], out);
        if i + 1 < count || closed {
            join(points[(i + 1) % n], d, along(i + 1), pen, out);
        }
    }
    if pen.cap == Cap::Round && !closed {
        circle(points[0], pen, out);
        circle(points[n - 1], pen, out);
    }
}

fn join(p: [f32; 2], from: [f32; 2], to: [f32; 2], pen: &Pen, out: &mut Vec<Poly>) {
    let cross = from[0] * to[1] - from[1] * to[0];
    let dot = from[0] * to[0] + from[1] * to[1];
    if cross.abs() < 1e-6 && dot > 0.0 {
        return;
    }
    // The steps of a curve are near enough to straight for a plain corner.
    let smooth = dot > 0.97;
    if pen.join == Join::Round && !smooth {
        return circle(p, pen, out);
    }
    let h = if cross > 0.0 { -pen.width / 2.0 } else { pen.width / 2.0 };
    let (a, b) = ([-from[1] * h, from[0] * h], [-to[1] * h, to[0] * h]);
    let mut corner = vec![p, [p[0] + a[0], p[1] + a[1]]];
    // One over the sine of half the angle, squared, is 2 / (1 + dot).
    if (smooth || pen.join == Join::Miter && 2.0 <= pen.miter * pen.miter * (1.0 + dot)) && 1.0 + dot > 1e-6 {
        corner.push([p[0] + (a[0] + b[0]) / (1.0 + dot), p[1] + (a[1] + b[1]) / (1.0 + dot)]);
    }
    corner.push([p[0] + b[0], p[1] + b[1]]);
    add(corner, out);
}
