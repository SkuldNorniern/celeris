//! What shapes are filled with, and how that mixes with what is there.

use std::sync::Arc;

use super::raster::apply;
use super::{Matrix, Pixels};

/// Red, green, blue and alpha from 0 to 1, not multiplied.
pub(super) type Rgba = [f32; 4];

pub(super) enum Ink {
    Solid(Rgba),
    Linear { from: [f32; 2], to: [f32; 2], stops: Vec<(f32, Rgba)>, back: Matrix },
    Radial { from: [f32; 3], to: [f32; 3], stops: Vec<(f32, Rgba)>, back: Matrix },
    Conic { angle: f32, at: [f32; 2], stops: Vec<(f32, Rgba)>, back: Matrix },
    Picture(Picture),
}

pub(super) struct Picture {
    pub pixels: Arc<Pixels>,
    /// From the canvas to the picture's pixels.
    pub back: Matrix,
    pub repeat: [bool; 2],
    /// The part of the picture that is used: left, top, right and bottom.
    pub part: [f32; 4],
    /// Whether there is nothing past the part, or its edge goes on.
    pub cut: bool,
    pub smooth: bool,
    /// Samples across a pixel, more than one when the picture is made smaller.
    pub samples: [u32; 2],
}

fn ramp(stops: &[(f32, Rgba)], t: f32) -> Rgba {
    let Some(next) = stops.iter().position(|(at, _)| *at > t) else { return stops.last().map_or([0.0; 4], |s| s.1) };
    let (b, to) = stops[next];
    let Some((a, from)) = next.checked_sub(1).map(|i| stops[i]) else { return to };
    let part = (t - a) / (b - a);
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * part)
}

impl Ink {
    /// The colour in the middle of a pixel.
    pub fn at(&self, x: i32, y: i32) -> Rgba {
        let p = [x as f32 + 0.5, y as f32 + 0.5];
        match self {
            Self::Solid(color) => *color,
            Self::Linear { from, to, stops, back } => {
                let p = apply(back, p);
                let d = [to[0] - from[0], to[1] - from[1]];
                let long = d[0] * d[0] + d[1] * d[1];
                if long == 0.0 {
                    return [0.0; 4];
                }
                ramp(stops, ((p[0] - from[0]) * d[0] + (p[1] - from[1]) * d[1]) / long)
            }
            Self::Radial { from, to, stops, back } => {
                let p = apply(back, p);
                circles(*from, *to, p).map_or([0.0; 4], |t| ramp(stops, t))
            }
            Self::Conic { angle, at, stops, back } => {
                let p = apply(back, p);
                let turn = ((p[1] - at[1]).atan2(p[0] - at[0]) - angle) / std::f32::consts::TAU;
                ramp(stops, turn.rem_euclid(1.0))
            }
            Self::Picture(picture) => picture.at(p),
        }
    }
}

/// Where on the way from one circle to the other the last circle through `p` is.
fn circles(from: [f32; 3], to: [f32; 3], p: [f32; 2]) -> Option<f32> {
    let [dx, dy, dr] = [0, 1, 2].map(|i| f64::from(to[i]) - f64::from(from[i]));
    let (px, py, r0) = (f64::from(p[0] - from[0]), f64::from(p[1] - from[1]), f64::from(from[2]));
    if dx == 0.0 && dy == 0.0 && dr == 0.0 {
        return None;
    }
    let a = dx * dx + dy * dy - dr * dr;
    let b = px * dx + py * dy + r0 * dr;
    let c = px * px + py * py - r0 * r0;
    let fits = |t: f64| (t.is_finite() && r0 + t * dr >= 0.0).then_some(t as f32);
    if a.abs() < 1e-9 {
        return fits(c / (2.0 * b));
    }
    let root = b * b - a * c;
    if root < 0.0 {
        return None;
    }
    let (one, two) = ((b + root.sqrt()) / a, (b - root.sqrt()) / a);
    fits(one.max(two)).or_else(|| fits(one.min(two)))
}

impl Picture {
    /// Whether each pixel of the canvas is one of the picture.
    pub fn is_still(&self) -> bool {
        !self.smooth && !self.cut && self.back[..4] == [1.0, 0.0, 0.0, 1.0]
    }

    pub fn still(&self, x: i32, y: i32) -> [u8; 4] {
        self.pixel(i64::from(x) + self.back[4].round() as i64, i64::from(y) + self.back[5].round() as i64)
    }

    fn at(&self, p: [f32; 2]) -> Rgba {
        let [nx, ny] = self.samples;
        if nx * ny <= 1 {
            return self.sample(apply(&self.back, p));
        }
        let mut sum = [0.0f32; 4];
        for i in 0..nx {
            for j in 0..ny {
                let q = [p[0] - 0.5 + (i as f32 + 0.5) / nx as f32, p[1] - 0.5 + (j as f32 + 0.5) / ny as f32];
                let c = self.sample(apply(&self.back, q));
                for k in 0..3 {
                    sum[k] += c[k] * c[3];
                }
                sum[3] += c[3];
            }
        }
        if sum[3] <= 0.0 {
            return [0.0; 4];
        }
        [sum[0] / sum[3], sum[1] / sum[3], sum[2] / sum[3], sum[3] / (nx * ny) as f32]
    }

    fn sample(&self, p: [f32; 2]) -> Rgba {
        if self.cut {
            let [x0, y0, x1, y1] = self.part;
            if !self.repeat[0] && !(x0..x1).contains(&p[0]) || !self.repeat[1] && !(y0..y1).contains(&p[1]) {
                return [0.0; 4];
            }
        }
        if !self.smooth {
            return self.pixel(p[0].floor() as i64, p[1].floor() as i64).map(|n| f32::from(n) / 255.0);
        }
        let (x, y) = (p[0] - 0.5, p[1] - 0.5);
        let (fx, fy) = (x - x.floor(), y - y.floor());
        let (x, y) = (x.floor() as i64, y.floor() as i64);
        let mut sum = [0.0f32; 4];
        for (dx, dy, share) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            if share < 1e-4 {
                continue;
            }
            let c = self.pixel(x + dx, y + dy).map(f32::from);
            let a = c[3] * share;
            for k in 0..3 {
                sum[k] += c[k] * a;
            }
            sum[3] += a;
        }
        if sum[3] <= 0.0 {
            return [0.0; 4];
        }
        [sum[0] / sum[3] / 255.0, sum[1] / sum[3] / 255.0, sum[2] / sum[3] / 255.0, (sum[3] / 255.0).min(1.0)]
    }

    fn pixel(&self, x: i64, y: i64) -> [u8; 4] {
        let within = |n: i64, size: u32, repeat: bool, lo: f32, hi: f32| {
            if repeat {
                n.rem_euclid(i64::from(size.max(1)))
            } else {
                n.clamp(lo.floor() as i64, (hi.ceil() as i64 - 1).max(lo.floor() as i64)).clamp(0, i64::from(size.max(1)) - 1)
            }
        };
        let x = within(x, self.pixels.width, self.repeat[0], self.part[0], self.part[2]) as usize;
        let y = within(y, self.pixels.height, self.repeat[1], self.part[1], self.part[3]) as usize;
        let at = (y * self.pixels.width as usize + x) * 4;
        self.pixels.rgba.get(at..at + 4).map_or([0; 4], |p| [p[0], p[1], p[2], p[3]])
    }
}

/// `globalCompositeOperation`, in the order `canvas_prelude.js` counts them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mix {
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
    /// A blend mode, from `multiply` on.
    Blend(u8),
}

impl Mix {
    pub fn from_number(n: u32) -> Self {
        use Mix::*;
        [SourceOver, SourceIn, SourceOut, SourceAtop, DestinationOver, DestinationIn, DestinationOut, DestinationAtop, Lighter, Copy, Xor]
            .get(n as usize)
            .copied()
            .unwrap_or_else(|| if n < 26 { Blend(n as u8 - 11) } else { SourceOver })
    }

    /// Whether it changes pixels the shape does not cover.
    pub fn reaches_all(self) -> bool {
        matches!(self, Self::SourceIn | Self::SourceOut | Self::DestinationIn | Self::DestinationAtop | Self::Copy)
    }

    /// Puts `source` on a pixel, as far as the clip `share` lets it.
    pub fn put(self, pixel: &mut [u8; 4], source: Rgba, share: f32) {
        let back = pixel.map(|n| f32::from(n) / 255.0);
        let (sa, ba) = (source[3], back[3]);
        let mut color = [source[0], source[1], source[2]];
        let (fa, fb) = match self {
            Self::SourceOver => (1.0, 1.0 - sa),
            Self::SourceIn => (ba, 0.0),
            Self::SourceOut => (1.0 - ba, 0.0),
            Self::SourceAtop => (ba, 1.0 - sa),
            Self::DestinationOver => (1.0 - ba, 1.0),
            Self::DestinationIn => (0.0, sa),
            Self::DestinationOut => (0.0, 1.0 - sa),
            Self::DestinationAtop => (1.0 - ba, sa),
            Self::Lighter => (1.0, 1.0),
            Self::Copy => (1.0, 0.0),
            Self::Xor => (1.0 - ba, 1.0 - sa),
            Self::Blend(mode) => {
                let mixed = blend(mode, color, [back[0], back[1], back[2]]);
                color = std::array::from_fn(|i| color[i] * (1.0 - ba) + mixed[i] * ba);
                (1.0, 1.0 - sa)
            }
        };
        let all = (sa * fa + ba * fb).min(1.0);
        // Between what was there and the result, both multiplied by their alpha.
        let a = ba + (all - ba) * share;
        if a <= 0.0 {
            *pixel = [0; 4];
            return;
        }
        for i in 0..3 {
            let sum = (color[i] * sa * fa + back[i] * ba * fb).min(1.0);
            let c = back[i] * ba + (sum - back[i] * ba) * share;
            pixel[i] = (c / a * 255.0 + 0.5) as u8;
        }
        pixel[3] = (a * 255.0 + 0.5) as u8;
    }
}

fn blend(mode: u8, s: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let hard = |s: f32, b: f32| if s <= 0.5 { 2.0 * s * b } else { 1.0 - 2.0 * (1.0 - s) * (1.0 - b) };
    let light = |c: [f32; 3]| 0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2];
    let spread = |c: [f32; 3]| c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2]);
    let lit = |c: [f32; 3], l: f32| {
        let c = c.map(|n| n + l - light(c));
        let (l, lo, hi) = (light(c), c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
        let c = if lo < 0.0 { c.map(|n| l + (n - l) * l / (l - lo)) } else { c };
        if hi > 1.0 { c.map(|n| l + (n - l) * (1.0 - l) / (hi - l)) } else { c }
    };
    let spread_to = |c: [f32; 3], to: f32| {
        let (lo, wide) = (c[0].min(c[1]).min(c[2]), spread(c));
        if wide > 0.0 { c.map(|n| (n - lo) * to / wide) } else { [0.0; 3] }
    };
    match mode {
        11 => return lit(spread_to(s, spread(b)), light(b)),
        12 => return lit(spread_to(b, spread(s)), light(b)),
        13 => return lit(s, light(b)),
        14 => return lit(b, light(s)),
        _ => {}
    }
    std::array::from_fn(|i| {
        let (s, b) = (s[i], b[i]);
        match mode {
            0 => s * b,
            1 => s + b - s * b,
            2 => hard(b, s),
            3 => s.min(b),
            4 => s.max(b),
            5 if b <= 0.0 => 0.0,
            5 if s >= 1.0 => 1.0,
            5 => (b / (1.0 - s)).min(1.0),
            6 if b >= 1.0 => 1.0,
            6 if s <= 0.0 => 0.0,
            6 => 1.0 - ((1.0 - b) / s).min(1.0),
            7 => hard(s, b),
            8 if s <= 0.5 => b - (1.0 - 2.0 * s) * b * (1.0 - b),
            8 => {
                let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
                b + (2.0 * s - 1.0) * (d - b)
            }
            9 => (s - b).abs(),
            _ => s + b - 2.0 * s * b,
        }
    })
}
