//! Background layers, gradients and shadows: their computed values, and the
//! display items they become once the box's size is known.

use std::sync::Arc;

use super::computed::Len;
use super::{BackgroundFill, Color, DisplayItem, Gradient, GradientShape};

/// What one `background-image` layer paints.
#[derive(Clone, Debug, PartialEq)]
pub enum Picture {
    None,
    Url(String),
    Linear { line: Line, stops: Vec<Stop>, repeating: bool },
    Radial { circle: bool, extent: Extent, at: [Len; 2], stops: Vec<Stop>, repeating: bool },
}

/// The direction of a linear gradient.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Line {
    /// Radians, clockwise from "to top".
    Angle(f32),
    /// Towards a corner: -1, 0 or 1 along x and y.
    Corner(f32, f32),
}

/// How far a radial gradient reaches.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Size(Len, Len),
}

/// A colour of a gradient, with its place along the line when one is given.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stop {
    pub color: Color,
    pub at: Option<Len>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Cover,
    Contain,
    Lengths(Len, Len),
}

impl Size {
    pub const AUTO: Size = Size::Lengths(Len::Auto, Len::Auto);
}

/// The background layers of a box, topmost first. Lists shorter than `pictures` repeat.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layers {
    pub pictures: Vec<Picture>,
    pub sizes: Vec<Size>,
    pub positions: Vec<[Len; 2]>,
    pub repeats: Vec<[bool; 2]>,
}

/// One `box-shadow`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

/// How an image fills its box (`object-fit`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Fit {
    #[default]
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

/// The most stops a repeating gradient is unrolled into.
const MAX_STOPS: usize = 256;

fn cycle<T: Copy>(list: &[T], i: usize, default: T) -> T {
    if list.is_empty() { default } else { list[i % list.len()] }
}

/// Corner radii in pixels (top left, top right, bottom right, bottom left), scaled down
/// together so neighbours never overlap.
pub fn radii(corners: &[Len; 4], w: f32, h: f32) -> [f32; 4] {
    let base = w.min(h).max(0.0);
    let mut r = corners.map(|c| c.or_zero(base).max(0.0));
    let mut scale = 1.0f32;
    for (sum, side) in [(r[0] + r[1], w), (r[1] + r[2], h), (r[2] + r[3], w), (r[3] + r[0], h)] {
        if sum > side && sum > 0.0 {
            scale = scale.min(side.max(0.0) / sum);
        }
    }
    for corner in &mut r {
        *corner *= scale;
    }
    r
}

/// Radii of the edge `by` pixels further in.
pub fn inner_radii(r: [f32; 4], by: f32) -> [f32; 4] {
    r.map(|c| (c - by).max(0.0))
}

/// The rectangle an image of `natural` size takes in a `w` x `h` box: x, y, width, height.
pub fn fit(fit: Fit, position: &[Len; 2], natural: (f32, f32), w: f32, h: f32) -> [f32; 4] {
    let (iw, ih) = natural;
    if fit == Fit::Fill || iw <= 0.0 || ih <= 0.0 || w <= 0.0 || h <= 0.0 {
        return [0.0, 0.0, w, h];
    }
    let contain = (w / iw).min(h / ih);
    let scale = match fit {
        Fit::Contain => contain,
        Fit::Cover => (w / iw).max(h / ih),
        Fit::ScaleDown => contain.min(1.0),
        Fit::None | Fit::Fill => 1.0,
    };
    let (dw, dh) = (iw * scale, ih * scale);
    [position[0].or_zero(w - dw), position[1].or_zero(h - dh), dw, dh]
}

/// Paints `layers` over a box, the bottom layer first. `area` is the positioning area
/// (the padding box) and `clip` the border box, both relative to the box. `image` gives a
/// loaded image's natural size and bytes.
pub fn paint(
    layers: &Layers,
    clip: [f32; 4],
    corner: [f32; 4],
    area: [f32; 4],
    opacity: f32,
    image: &dyn Fn(&str) -> Option<(f32, f32, Arc<[u8]>)>,
    out: &mut Vec<DisplayItem>,
) {
    let [ax, ay, aw, ah] = area;
    if aw <= 0.0 || ah <= 0.0 || clip[2] <= 0.0 || clip[3] <= 0.0 {
        return;
    }
    for (i, picture) in layers.pictures.iter().enumerate().rev() {
        let size = cycle(&layers.sizes, i, Size::AUTO);
        let mut data = None;
        let mut natural = None;
        if let Picture::Url(url) = picture
            && let Some((w, h, bytes)) = image(url)
        {
            natural = (w > 0.0 && h > 0.0).then_some((w, h));
            data = Some(bytes);
        }
        let (tw, th) = tile_size(size, natural, aw, ah);
        if tw <= 0.0 || th <= 0.0 {
            continue;
        }
        let position = cycle(&layers.positions, i, [Len::ZERO; 2]);
        let tile = [ax - clip[0] + position[0].or_zero(aw - tw), ay - clip[1] + position[1].or_zero(ah - th), tw, th];
        let fill = match picture {
            Picture::None => continue,
            Picture::Url(url) => BackgroundFill::Image { url: url.clone(), data, opacity },
            _ => match gradient(picture, tw, th, opacity) {
                Some(gradient) => BackgroundFill::Gradient(Arc::new(gradient)),
                None => continue,
            },
        };
        out.push(DisplayItem::Background {
            x: clip[0],
            y: clip[1],
            width: clip[2],
            height: clip[3],
            radii: corner,
            tile,
            repeat: cycle(&layers.repeats, i, [true; 2]),
            fill,
        });
    }
}

/// Where a mask image sits in its box: x, y, width, height, kept inside the box.
pub fn mask_rect(size: Size, position: &[Len; 2], natural: Option<(f32, f32)>, w: f32, h: f32) -> [f32; 4] {
    let (tw, th) = tile_size(size, natural, w, h);
    if tw <= 0.0 || th <= 0.0 || tw > w + 0.5 || th > h + 0.5 {
        return [0.0, 0.0, w, h];
    }
    [position[0].or_zero(w - tw), position[1].or_zero(h - th), tw, th]
}

fn tile_size(size: Size, natural: Option<(f32, f32)>, aw: f32, ah: f32) -> (f32, f32) {
    match (size, natural) {
        (Size::Cover, Some((w, h))) => {
            let s = (aw / w).max(ah / h);
            (w * s, h * s)
        }
        (Size::Contain, Some((w, h))) => {
            let s = (aw / w).min(ah / h);
            (w * s, h * s)
        }
        (Size::Lengths(w, h), natural) => match (w.resolve(aw), h.resolve(ah), natural) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((nw, nh))) => (w, w * nh / nw),
            (None, Some(h), Some((nw, nh))) => (h * nw / nh, h),
            (None, None, Some(natural)) => natural,
            (w, h, None) => (w.unwrap_or(aw), h.unwrap_or(ah)),
        },
        (_, None) => (aw, ah),
    }
}

/// A gradient picture resolved for a `w` x `h` tile.
fn gradient(picture: &Picture, w: f32, h: f32, opacity: f32) -> Option<Gradient> {
    let (shape, length, stops, repeating) = match picture {
        Picture::Linear { line, stops, repeating } => {
            let (dx, dy) = match *line {
                Line::Angle(a) => (a.sin(), -a.cos()),
                // The line towards a corner is perpendicular to the other diagonal.
                Line::Corner(x, y) if x != 0.0 && y != 0.0 => {
                    let n = (h * h + w * w).sqrt();
                    (x * h / n, y * w / n)
                }
                Line::Corner(x, y) => (x, y),
            };
            let length = (w * dx).abs() + (h * dy).abs();
            let (cx, cy) = (w / 2.0, h / 2.0);
            let half = length / 2.0;
            let shape = GradientShape::Linear { start: (cx - dx * half, cy - dy * half), end: (cx + dx * half, cy + dy * half) };
            (shape, length, stops, *repeating)
        }
        Picture::Radial { circle, extent, at, stops, repeating } => {
            let (cx, cy) = (at[0].or_zero(w), at[1].or_zero(h));
            let (near_x, far_x) = (cx.abs().min((w - cx).abs()), cx.abs().max((w - cx).abs()));
            let (near_y, far_y) = (cy.abs().min((h - cy).abs()), cy.abs().max((h - cy).abs()));
            let corner = |x: f32, y: f32| {
                if *circle {
                    let r = (x * x + y * y).sqrt();
                    (r, r)
                } else {
                    (x * std::f32::consts::SQRT_2, y * std::f32::consts::SQRT_2)
                }
            };
            let (rx, ry) = match *extent {
                Extent::ClosestSide if *circle => (near_x.min(near_y), near_x.min(near_y)),
                Extent::FarthestSide if *circle => (far_x.max(far_y), far_x.max(far_y)),
                Extent::ClosestSide => (near_x, near_y),
                Extent::FarthestSide => (far_x, far_y),
                Extent::ClosestCorner => corner(near_x, near_y),
                Extent::FarthestCorner => corner(far_x, far_y),
                Extent::Size(rx, ry) => (rx.or_zero(w), ry.or_zero(h)),
            };
            (GradientShape::Radial { center: (cx, cy), radius: (rx.max(0.01), ry.max(0.01)) }, rx, stops, *repeating)
        }
        Picture::None | Picture::Url(_) => return None,
    };
    let stops = place_stops(stops, length, repeating);
    let fade = |c: Color| {
        let (r, g, b, a) = c.rgba();
        Color::new(r, g, b, (a as f32 * opacity) as u8)
    };
    (!stops.is_empty()).then(|| Gradient { shape, stops: weighted(stops).into_iter().map(|(at, c)| (at, fade(c))).collect() })
}

/// Between two colours, each weighted by how opaque it is.
fn mix(a: Color, b: Color, t: f32) -> Color {
    super::animation::colour(a, b, t)
}

/// The stops for a painter that blends channels on their own: between colours of different
/// opacity it is given steps on the way, so `transparent` fades a colour and does not darken it.
fn weighted(stops: Vec<(f32, Color)>) -> Vec<(f32, Color)> {
    let mut out: Vec<(f32, Color)> = Vec::with_capacity(stops.len());
    for (i, &(at, color)) in stops.iter().enumerate() {
        let (r, g, b, a) = color.rgba();
        if let Some(&(from, before)) = i.checked_sub(1).and_then(|i| stops.get(i)) {
            let (r0, g0, b0, a0) = before.rgba();
            if a0 == 0 && a > 0 {
                out.push((from, Color::new(r, g, b, 0)));
            } else if a == 0 {
                out.push((at, Color::new(r0, g0, b0, 0)));
                continue;
            } else if a0 != a && (r0, g0, b0) != (r, g, b) {
                out.extend([0.25, 0.5, 0.75].map(|t| (from + (at - from) * t, mix(before, color, t))));
            }
        }
        out.push((at, color));
    }
    out
}

/// Every stop's place from 0 to 1: missing ones are spread evenly between their
/// neighbours, and a repeating gradient is unrolled over the whole line.
fn place_stops(stops: &[Stop], length: f32, repeating: bool) -> Vec<(f32, Color)> {
    if stops.is_empty() {
        return Vec::new();
    }
    let last = stops.len() - 1;
    let mut at: Vec<Option<f32>> = stops.iter().map(|s| s.at.and_then(|l| l.resolve(length)).map(|px| if length > 0.0 { px / length } else { 0.0 })).collect();
    at[0].get_or_insert(0.0);
    at[last].get_or_insert(1.0);
    let mut floor = f32::MIN;
    for place in at.iter_mut().flatten() {
        *place = place.max(floor);
        floor = *place;
    }
    let mut i = 0;
    while i < last {
        let mut j = i + 1;
        while at[j].is_none() {
            j += 1;
        }
        let (a, b) = (at[i].unwrap_or(0.0), at[j].unwrap_or(1.0));
        for (k, slot) in at.iter_mut().enumerate().take(j).skip(i + 1) {
            *slot = Some(a + (b - a) * (k - i) as f32 / (j - i) as f32);
        }
        i = j;
    }
    let mut placed: Vec<(f32, Color)> = at.into_iter().map(|a| a.unwrap_or(0.0)).zip(stops.iter().map(|s| s.color)).collect();
    let (first, end) = (placed[0].0, placed[last].0);
    let period = end - first;
    if repeating && period > 0.001 && (first > 0.0 || end < 1.0) {
        let from = (-first / period).floor() as i32 - i32::from(first > 0.0);
        let to = ((1.0 - first) / period).ceil() as i32;
        if (to - from + 1) as usize * placed.len() <= MAX_STOPS {
            placed = (from..=to).flat_map(|n| placed.iter().map(move |(at, c)| (at + n as f32 * period, *c)).collect::<Vec<_>>()).collect();
        }
    }
    clip_stops(placed)
}

/// Cuts a stop list to the 0 to 1 range, with the colour at each cut.
fn clip_stops(stops: Vec<(f32, Color)>) -> Vec<(f32, Color)> {
    let color_at = |t: f32| {
        let mut previous = stops[0];
        for &(at, color) in &stops {
            if at >= t {
                let span = at - previous.0;
                return if span > 0.0 { mix(previous.1, color, ((t - previous.0) / span).clamp(0.0, 1.0)) } else { color };
            }
            previous = (at, color);
        }
        previous.1
    };
    let mut out = Vec::with_capacity(stops.len() + 2);
    if stops[0].0 < 0.0 {
        out.push((0.0, color_at(0.0)));
    }
    out.extend(stops.iter().copied().filter(|(at, _)| (0.0..=1.0).contains(at)));
    if stops[stops.len() - 1].0 > 1.0 || out.is_empty() {
        out.push((1.0, color_at(1.0)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Color = Color { r: 255, g: 0, b: 0, a: 255 };
    const BLUE: Color = Color { r: 0, g: 0, b: 255, a: 255 };

    fn stop(color: Color, pct: Option<f32>) -> Stop {
        Stop { color, at: pct.map(|pct| Len::Fixed { px: 0.0, pct }) }
    }

    #[test]
    fn a_clear_stop_takes_the_colour_beside_it() {
        let white = Color::new(255, 255, 255, 100);
        let clear = Color::new(0, 0, 0, 0);
        let faded = Color::new(255, 255, 255, 0);
        assert_eq!(weighted(vec![(0.0, clear), (0.5, white), (1.0, clear)]), vec![(0.0, clear), (0.0, faded), (0.5, white), (1.0, faded)]);
    }

    #[test]
    fn stops_without_a_place_are_spread_evenly() {
        let placed = place_stops(&[stop(RED, None), stop(BLUE, None), stop(RED, None)], 100.0, false);
        assert_eq!(placed.iter().map(|s| s.0).collect::<Vec<_>>(), [0.0, 0.5, 1.0]);
    }

    #[test]
    fn a_repeating_gradient_covers_the_whole_line() {
        let placed = place_stops(&[stop(RED, Some(0.0)), stop(BLUE, Some(25.0))], 100.0, true);
        assert_eq!(placed.first().map(|s| s.0), Some(0.0));
        assert_eq!(placed.last().map(|s| s.0), Some(1.0));
        assert!(placed.len() >= 8, "{placed:?}");
    }

    #[test]
    fn corners_shrink_together_when_they_overlap() {
        assert_eq!(radii(&[Len::px(100.0); 4], 80.0, 40.0), [20.0; 4]);
        assert_eq!(radii(&[Len::Fixed { px: 0.0, pct: 50.0 }; 4], 90.0, 90.0), [45.0; 4]);
        assert_eq!(radii(&[Len::px(10.0), Len::ZERO, Len::ZERO, Len::ZERO], 80.0, 40.0), [10.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn cover_and_contain_keep_the_ratio() {
        let centre = [Len::Fixed { px: 0.0, pct: 50.0 }; 2];
        assert_eq!(fit(Fit::Cover, &centre, (200.0, 100.0), 50.0, 50.0), [-25.0, 0.0, 100.0, 50.0]);
        assert_eq!(fit(Fit::Contain, &centre, (200.0, 100.0), 50.0, 50.0), [0.0, 12.5, 50.0, 25.0]);
    }
}
