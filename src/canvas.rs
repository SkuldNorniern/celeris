//! The 2D canvas. Celeris draws it itself; the embedder's [`CanvasBackend`] gives the shapes of
//! letters and reads picture files, and it paints the canvases its display lists hold
//! ([`DisplayItem::Canvas`]).
//!
//! [`DisplayItem::Canvas`]: crate::rendering::DisplayItem::Canvas

mod ink;
mod raster;
mod stroke;

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use ink::{Ink, Mix, Picture};
use raster::{Area, Poly, apply, inverse};
use stroke::{Cap, Join, Pen};

use crate::rendering::{DisplayItem, TextStyle};

pub type Matrix = [f32; 6];

/// Pixels of a canvas or a picture: red, green, blue and alpha, not multiplied, from the top left.
#[derive(Clone, Default)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pixels({}x{})", self.width, self.height)
    }
}

/// A shape as numbers: 0 x y moves, 1 x y draws a line, 2 a quadratic curve (control, end), 3 a
/// cubic one (control, control, end) and 4 closes. Y goes down.
#[derive(Clone, Debug, Default)]
pub struct Outline(pub Vec<f32>);

impl Outline {
    pub fn move_to(&mut self, x: f32, y: f32) {
        self.0.extend([0.0, x, y]);
    }
    pub fn line_to(&mut self, x: f32, y: f32) {
        self.0.extend([1.0, x, y]);
    }
    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.0.extend([2.0, cx, cy, x, y]);
    }
    pub fn cubic_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.0.extend([3.0, ax, ay, bx, by, x, y]);
    }
    pub fn close(&mut self) {
        self.0.push(4.0);
    }

    /// Every point moved to (`x`, `y`) after its left is made `squeeze` times as far.
    pub(crate) fn place(&mut self, squeeze: f32, x: f32, y: f32) {
        let mut at = 0;
        while let Some(kind) = self.0.get(at) {
            let numbers = [2, 2, 4, 6].get(*kind as usize).copied().unwrap_or(0);
            let end = (at + 1 + numbers).min(self.0.len());
            for point in self.0[at + 1..end].as_chunks_mut::<2>().0 {
                *point = [point[0] * squeeze + x, point[1] + y];
            }
            at = end;
        }
    }

    /// Left, top, right and bottom of what it covers. `None` when it covers nothing.
    pub(crate) fn bounds(&self) -> Option<[f32; 4]> {
        let polys = raster::flatten(&self.0, &IDENTITY);
        polys.iter().flat_map(|poly| &poly.points).fold(None, |all, [x, y]| {
            let [l, t, r, b] = all.unwrap_or([*x, *y, *x, *y]);
            Some([l.min(*x), t.min(*y), r.max(*x), b.max(*y)])
        })
    }
}

const IDENTITY: Matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

/// What canvases need from the embedder.
pub trait CanvasBackend: Send + Sync {
    /// The letters of `text` with the pen starting at the origin, on the baseline.
    fn outline(&self, text: &str, style: &TextStyle) -> Outline;

    /// The pixels of a picture file.
    fn decode(&self, file: &[u8]) -> Option<Pixels>;
}

/// The longest side of a canvas, as in other browsers.
const MOST_SIDE: u32 = 16_384;
/// Bytes of all canvases of one thread's pages together.
const MOST_BYTES: usize = 768 << 20;
/// Bytes of one canvas.
const MOST_ONE: usize = 256 << 20;
const MOST_BLUR: f32 = 200.0;

/// What a clip leaves: an area, and how much of each of its pixels.
struct Clip {
    area: Area,
    share: Option<Vec<f32>>,
}

impl Clip {
    fn share(&self, x: i32, y: i32) -> f32 {
        self.share.as_ref().map_or(1.0, |share| share[(y - self.area.y0) as usize * self.area.width() + (x - self.area.x0) as usize])
    }
}

#[derive(Default)]
struct Surface {
    pixels: Arc<Pixels>,
    clip: Option<Rc<Clip>>,
    saved: Vec<Option<Rc<Clip>>>,
    /// Holds something of another site, so the page may not read it.
    tainted: bool,
}

#[derive(Default)]
struct Store {
    last: u32,
    surfaces: HashMap<u32, Surface>,
    /// The canvas each element shows.
    shown: HashMap<usize, u32>,
    bytes: usize,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::default();
}

/// The canvases of one page; they go with it.
#[derive(Default)]
pub(crate) struct Canvases {
    own: std::collections::HashSet<u32>,
    pub(crate) backend: Option<Arc<dyn CanvasBackend>>,
}

impl Drop for Canvases {
    fn drop(&mut self) {
        // At the thread's end the store may be gone already.
        let _ = STORE.try_with(|store| {
            let mut store = store.borrow_mut();
            for id in &self.own {
                store.free(*id);
            }
        });
    }
}

/// How a page's context stands when it draws, as `canvas_prelude.js` writes it.
struct Look<'a> {
    matrix: Matrix,
    alpha: f32,
    blur: f32,
    offset: [f32; 2],
    shadow: [f32; 4],
    smooth: bool,
    mix: Mix,
    pen: Pen<'a>,
}

impl<'a> Look<'a> {
    const LONG: usize = 21;

    fn read(n: &'a [f32]) -> Option<Self> {
        if n.len() < Self::LONG || n.iter().any(|n| !n.is_finite()) {
            return None;
        }
        let matrix: Matrix = std::array::from_fn(|i| n[i]);
        Some(Self {
            matrix,
            alpha: n[6].clamp(0.0, 1.0),
            blur: n[7].clamp(0.0, MOST_BLUR),
            offset: [n[8], n[9]],
            shadow: std::array::from_fn(|i| n[17 + i]),
            smooth: n[15] != 0.0,
            mix: Mix::from_number(n[16] as u32),
            pen: Pen {
                width: n[10],
                miter: n[11],
                offset: n[12],
                cap: [Cap::Butt, Cap::Round, Cap::Square][(n[13] as usize).min(2)],
                join: [Join::Miter, Join::Round, Join::Bevel][(n[14] as usize).min(2)],
                dash: &n[Self::LONG..],
                scale: (matrix[0].hypot(matrix[1])).max(matrix[2].hypot(matrix[3])),
            },
        })
    }

    fn has_shadow(&self) -> bool {
        self.shadow[3] > 0.0 && self.mix != Mix::Copy && (self.blur > 0.0 || self.offset != [0.0; 2])
    }

    fn stroked(&self, path: &[f32], user: bool) -> Option<Vec<Poly>> {
        let mut polys = raster::flatten(path, if user { &self.matrix } else { &IDENTITY });
        let back = inverse(&self.matrix)?;
        polys.iter_mut().flat_map(|poly| &mut poly.points).for_each(|p| *p = apply(&back, *p));
        let mut pieces = stroke::stroke(&polys, &self.pen);
        pieces.iter_mut().flat_map(|poly| &mut poly.points).for_each(|p| *p = apply(&self.matrix, *p));
        Some(pieces)
    }
}

fn bytes_for(width: u32, height: u32) -> Option<usize> {
    let bytes = width as usize * height as usize * 4;
    (width <= MOST_SIDE && height <= MOST_SIDE && bytes <= MOST_ONE).then_some(bytes)
}

impl Store {
    fn add(&mut self, pixels: Pixels, tainted: bool) -> u32 {
        let bytes = pixels.rgba.len();
        if bytes != pixels.width as usize * pixels.height as usize * 4 || bytes_for(pixels.width, pixels.height).is_none() || self.bytes + bytes > MOST_BYTES {
            return 0;
        }
        self.bytes += bytes;
        // Past the last number the oldest canvases are long gone.
        self.last = self.last.wrapping_add(1).max(1);
        self.surfaces.insert(self.last, Surface { pixels: Arc::new(pixels), tainted, ..Surface::default() });
        self.last
    }

    fn free(&mut self, id: u32) {
        if let Some(surface) = self.surfaces.remove(&id) {
            self.bytes -= surface.pixels.rgba.len();
            self.shown.retain(|_, shown| *shown != id);
        }
    }

    fn resize(&mut self, id: u32, width: u32, height: u32) -> bool {
        let Some(surface) = self.surfaces.get_mut(&id) else { return false };
        self.bytes -= surface.pixels.rgba.len();
        let bytes = bytes_for(width, height).filter(|bytes| self.bytes + bytes <= MOST_BYTES);
        let taken = bytes.unwrap_or(0);
        self.bytes += taken;
        // One that is too large stays empty and takes no drawing.
        let (width, height) = if bytes.is_some() { (width, height) } else { (0, 0) };
        *surface = Surface { pixels: Arc::new(Pixels { width, height, rgba: vec![0; taken] }), ..Surface::default() };
        bytes.is_some()
    }

    /// Reads what a page fills with: a colour, a gradient with its stops, or a picture.
    fn ink(&self, n: &[f32], look: &Look) -> Option<(Ink, bool)> {
        let back = || inverse(&look.matrix);
        let stops = |from: usize| n.get(from..).unwrap_or_default().as_chunks::<5>().0.iter().map(|s| (s[0], [s[1], s[2], s[3], s[4]])).collect::<Vec<_>>();
        let part = |from: usize| n.get(from..from + 6);
        Some((
            match *n.first()? as u32 {
                0 => Ink::Solid(*n.get(1..5)?.first_chunk()?),
                1 => part(1).map(|g| Ink::Linear { from: [g[0], g[1]], to: [g[3], g[4]], stops: stops(7), back: IDENTITY })?.placed(back()?),
                2 => part(1).map(|g| Ink::Radial { from: [g[0], g[1], g[2]], to: [g[3], g[4], g[5]], stops: stops(7), back: IDENTITY })?.placed(back()?),
                3 => part(1).map(|g| Ink::Conic { at: [g[0], g[1]], angle: g[2], stops: stops(7), back: IDENTITY })?.placed(back()?),
                _ => {
                    let g: &[f32; 9] = n.get(1..10)?.first_chunk()?;
                    let own: Matrix = std::array::from_fn(|i| g[3 + i]);
                    let source = self.surfaces.get(&(g[0].to_bits()))?;
                    let back = mul(&inverse(&own)?, &back()?);
                    let (w, h) = (source.pixels.width as f32, source.pixels.height as f32);
                    let picture = Picture { pixels: Arc::clone(&source.pixels), back, repeat: [g[1] != 0.0, g[2] != 0.0], part: [0.0, 0.0, w, h], cut: true, smooth: look.smooth, samples: samples(&back) };
                    return (w > 0.0 && h > 0.0).then_some((Ink::Picture(picture), source.tainted));
                }
            },
            false,
        ))
    }

    /// Draws `source`'s part `from` into the box `to` (left, top, width and height each).
    fn draw(&mut self, id: u32, source: u32, from: [f32; 4], to: [f32; 4], look: &Look) {
        let Some(picture) = self.surfaces.get(&source) else { return };
        let (pixels, tainted) = (Arc::clone(&picture.pixels), picture.tainted);
        let ([sx, sy, sw, sh], [x, y, w, h]) = (from, to);
        if sw == 0.0 || sh == 0.0 || pixels.rgba.is_empty() {
            return;
        }
        // From the picture to the canvas and back.
        let place = mul(&look.matrix, &[w / sw, 0.0, 0.0, h / sh, x - sx * w / sw, y - sy * h / sh]);
        let Some(back) = inverse(&place) else { return };
        let whole = |n: f32| (n - n.round()).abs() < 1e-3;
        let still = back[..4] == IDENTITY[..4] && whole(back[4]) && whole(back[5]);
        let part = [sx.min(sx + sw).max(0.0), sy.min(sy + sh).max(0.0), sx.max(sx + sw).min(pixels.width as f32), sy.max(sy + sh).min(pixels.height as f32)];
        if part[0] >= part[2] || part[1] >= part[3] {
            return;
        }
        let shape = raster::flatten(&rect([part[0], part[1], part[2] - part[0], part[3] - part[1]]), &place);
        let ink = Ink::Picture(Picture { pixels, back, repeat: [false; 2], part, cut: false, smooth: look.smooth && !still, samples: samples(&back) });
        self.paint(id, &shape, false, &ink, look, tainted);
    }

    /// Clears whole pixels at once, as most pages do before a frame. False when the box or the clip
    /// has parts of pixels.
    fn wipe(&mut self, id: u32, [x, y, w, h]: [f32; 4], m: &Matrix) -> bool {
        let Some(surface) = self.surfaces.get_mut(&id) else { return true };
        if m[1] != 0.0 || m[2] != 0.0 || surface.clip.as_ref().is_some_and(|clip| clip.share.is_some()) {
            return false;
        }
        let (a, b) = (apply(m, [x, y]), apply(m, [x + w, y + h]));
        let whole = Area { x0: 0, y0: 0, x1: surface.pixels.width as i32, y1: surface.pixels.height as i32 };
        let within = |n: f32, most: i32| n.clamp(0.0, most as f32);
        let sides = [within(a[0].min(b[0]), whole.x1), within(a[1].min(b[1]), whole.y1), within(a[0].max(b[0]), whole.x1), within(a[1].max(b[1]), whole.y1)];
        if sides.iter().any(|n| n.fract() != 0.0) {
            return false;
        }
        let [x0, y0, x1, y1] = sides.map(|n| n as i32);
        let area = surface.clip.as_ref().map_or(whole, |clip| clip.area.meet(whole)).meet(Area { x0, y0, x1, y1 });
        if !area.is_empty() {
            let width = whole.width();
            let rgba = Arc::make_mut(&mut surface.pixels).rgba.as_chunks_mut::<4>().0;
            for y in area.y0..area.y1 {
                rgba[y as usize * width..][area.x0 as usize..area.x1 as usize].fill([0; 4]);
            }
        }
        true
    }

    fn paint(&mut self, id: u32, shape: &[Poly], even_odd: bool, ink: &Ink, look: &Look, tainted: bool) {
        let Some(surface) = self.surfaces.get_mut(&id) else { return };
        surface.tainted |= tainted;
        let whole = Area { x0: 0, y0: 0, x1: surface.pixels.width as i32, y1: surface.pixels.height as i32 };
        let area = surface.clip.as_ref().map_or(whole, |clip| clip.area.meet(whole));
        if area.is_empty() {
            return;
        }
        let clip = surface.clip.as_deref();
        let width = whole.width();
        let rgba = Arc::make_mut(&mut surface.pixels).rgba.as_chunks_mut::<4>().0;
        let mut put = |mix: Mix, x: i32, y: i32, color: [f32; 4]| {
            let share = clip.map_or(1.0, |clip| clip.share(x, y));
            if share > 0.0 {
                mix.put(&mut rgba[y as usize * width + x as usize], color, share);
            }
        };
        if look.has_shadow() {
            shadow(shape, even_odd, ink, look, area, |x, y, a| put(look.mix, x, y, [look.shadow[0], look.shadow[1], look.shadow[2], a]));
        }
        if look.mix.reaches_all() {
            let mut cover = vec![0.0f32; area.width() * (area.y1 - area.y0) as usize];
            raster::fill(shape, even_odd, area, |y, x, line| {
                let at = (y - area.y0) as usize * area.width() + (x - area.x0) as usize;
                cover[at..at + line.len()].copy_from_slice(line);
            });
            for (y, line) in (area.y0..).zip(cover.chunks(area.width())) {
                for (x, cover) in (area.x0..).zip(line) {
                    let mut color = if *cover > 0.0 { ink.at(x, y) } else { [0.0; 4] };
                    color[3] *= cover * look.alpha;
                    put(look.mix, x, y, color);
                }
            }
            return;
        }
        // Most of what pages draw: one colour over what is there.
        if let (Ink::Solid(color), Mix::SourceOver, None) = (ink, look.mix, clip.filter(|clip| clip.share.is_some())) {
            let bytes = [color[0], color[1], color[2]].map(|n| (n * 255.0 + 0.5) as u8);
            let alpha = color[3] * look.alpha;
            raster::fill(shape, even_odd, area, |y, x, line| {
                let at = y as usize * width + x as usize;
                for (pixel, cover) in rgba[at..at + line.len()].iter_mut().zip(line) {
                    let a = (alpha * cover * 255.0 + 0.5) as u32;
                    if a == 255 {
                        *pixel = [bytes[0], bytes[1], bytes[2], 255];
                    } else if pixel[3] == 255 {
                        for i in 0..3 {
                            pixel[i] = ((u32::from(bytes[i]) * a + u32::from(pixel[i]) * (255 - a) + 127) / 255) as u8;
                        }
                    } else if a > 0 {
                        Mix::SourceOver.put(pixel, [color[0], color[1], color[2], alpha * cover], 1.0);
                    }
                }
            });
            return;
        }
        // A picture drawn as it is, pixel on pixel.
        if let (Ink::Picture(picture), Mix::SourceOver, None) = (ink, look.mix, clip.filter(|clip| clip.share.is_some()))
            && picture.is_still()
            && look.alpha == 1.0
        {
            raster::fill(shape, even_odd, area, |y, x, line| {
                let at = y as usize * width + x as usize;
                for ((x, pixel), cover) in (x..).zip(&mut rgba[at..at + line.len()]).zip(line) {
                    let from = picture.still(x, y);
                    if from[3] == 255 && *cover == 1.0 || pixel[3] == 0 && *cover == 1.0 {
                        *pixel = from;
                    } else if from[3] > 0 {
                        let color = from.map(|n| f32::from(n) / 255.0);
                        Mix::SourceOver.put(pixel, [color[0], color[1], color[2], color[3] * cover], 1.0);
                    }
                }
            });
            return;
        }
        raster::fill(shape, even_odd, area, |y, x, line| {
            for (x, cover) in (x..).zip(line) {
                if *cover > 0.0 {
                    let mut color = ink.at(x, y);
                    color[3] *= cover * look.alpha;
                    if color[3] > 0.0 {
                        put(look.mix, x, y, color);
                    }
                }
            }
        });
    }

    fn clip(&mut self, id: u32, shape: &[Poly], even_odd: bool) {
        let Some(surface) = self.surfaces.get_mut(&id) else { return };
        let whole = Area { x0: 0, y0: 0, x1: surface.pixels.width as i32, y1: surface.pixels.height as i32 };
        let old = surface.clip.take();
        let within = old.as_ref().map_or(whole, |clip| clip.area.meet(whole));
        let (mut area, mut box_only) = (Area { x0: i32::MAX, y0: i32::MAX, x1: i32::MIN, y1: i32::MIN }, true);
        let mut lines: Vec<(i32, i32, Vec<f32>)> = Vec::new();
        raster::fill(shape, even_odd, within, |y, x, line| {
            let line: Vec<f32> = match &old {
                Some(clip) if clip.share.is_some() => (x..).zip(line).map(|(x, share)| share * clip.share(x, y)).collect(),
                _ => line.to_vec(),
            };
            let end = x + line.len() as i32;
            box_only &= line.iter().all(|share| *share == 1.0) && (lines.is_empty() || (x, end) == (area.x0, area.x1));
            area = Area { x0: area.x0.min(x), y0: area.y0.min(y), x1: area.x1.max(end), y1: area.y1.max(y + 1) };
            lines.push((y, x, line));
        });
        if lines.is_empty() {
            area = Area { x0: 0, y0: 0, x1: 0, y1: 0 };
        }
        let share = (!box_only || lines.len() != (area.y1 - area.y0).max(0) as usize).then(|| {
            let mut share = vec![0.0; area.width() * (area.y1 - area.y0) as usize];
            for (y, x, line) in &lines {
                let at = (y - area.y0) as usize * area.width() + (x - area.x0) as usize;
                share[at..at + line.len()].copy_from_slice(line);
            }
            share
        });
        surface.clip = Some(Rc::new(Clip { area, share }));
    }
}

impl Ink {
    fn placed(mut self, to: Matrix) -> Self {
        if let Self::Linear { back, .. } | Self::Radial { back, .. } | Self::Conic { back, .. } = &mut self {
            *back = to;
        }
        self
    }
}

/// Does `b` first and then `a`.
fn mul(a: &Matrix, b: &Matrix) -> Matrix {
    let [x, y] = apply(a, [b[4], b[5]]);
    [a[0] * b[0] + a[2] * b[1], a[1] * b[0] + a[3] * b[1], a[0] * b[2] + a[2] * b[3], a[1] * b[2] + a[3] * b[3], x, y]
}

fn samples(back: &Matrix) -> [u32; 2] {
    [back[0].hypot(back[1]), back[2].hypot(back[3])].map(|step| if step > 1.5 { step.ceil().min(8.0) as u32 } else { 1 })
}

fn rect([x, y, w, h]: [f32; 4]) -> [f32; 13] {
    [0.0, x, y, 1.0, x + w, y, 1.0, x + w, y + h, 1.0, x, y + h, 4.0]
}

/// Calls `put` with how strong the shape's shadow is at each pixel of `area` it reaches.
fn shadow(shape: &[Poly], even_odd: bool, ink: &Ink, look: &Look, area: Area, mut put: impl FnMut(i32, i32, f32)) {
    let far = |n: f32| n.clamp(-1.0e6, 1.0e6);
    let (ox, oy) = (far(look.offset[0]).round() as i32, far(look.offset[1]).round() as i32);
    let sigma = look.blur / 2.0;
    let reach = (sigma * 3.0).ceil() as i32;
    // Where the parts of the shape are whose shadow is seen.
    let from = Area { x0: area.x0 - ox - reach, y0: area.y0 - oy - reach, x1: area.x1 - ox + reach, y1: area.y1 - oy + reach };
    let (w, h) = (from.width(), (from.y1 - from.y0) as usize);
    let mut cover = vec![0.0f32; w * h];
    let mut any = false;
    raster::fill(shape, even_odd, from, |y, x, line| {
        any = true;
        let at = (y - from.y0) as usize * w + (x - from.x0) as usize;
        for ((x, share), out) in (x..).zip(line).zip(&mut cover[at..]) {
            *out = share * ink.at(x, y)[3];
        }
    });
    if !any {
        return;
    }
    if sigma > 0.0 {
        // Three running means come close to the bell curve.
        let ideal = (4.0 * sigma * sigma + 1.0).sqrt();
        let narrow = (ideal as usize).max(1);
        let narrow = if narrow.is_multiple_of(2) { narrow - 1 } else { narrow };
        let n = narrow as f32;
        let small = ((3.0 * n * n + 12.0 * n + 9.0 - 12.0 * sigma * sigma) / (4.0 * n + 4.0)).round();
        let mut line = vec![0.0f32; w.max(h)];
        for pass in 0..3 {
            let wide = if (pass as f32) < small { narrow } else { narrow + 2 };
            for y in 0..h {
                mean(&mut cover[y * w..], 1, w, wide, &mut line);
            }
            for x in 0..w {
                mean(&mut cover[x..], w, h, wide, &mut line);
            }
        }
    }
    for y in area.y0..area.y1 {
        for x in area.x0..area.x1 {
            let a = cover[(y - oy - from.y0) as usize * w + (x - ox - from.x0) as usize] * look.shadow[3] * look.alpha;
            if a > 0.001 {
                put(x, y, a.min(1.0));
            }
        }
    }
}

/// The mean of `wide` neighbours, for `count` values that are `step` apart.
fn mean(data: &mut [f32], step: usize, count: usize, wide: usize, line: &mut [f32]) {
    let half = wide / 2;
    for (i, out) in line[..count].iter_mut().enumerate() {
        *out = data[i * step];
    }
    let mut sum: f32 = line[..half.min(count)].iter().sum();
    for i in 0..count {
        if i + half < count {
            sum += line[i + half];
        }
        if i > half {
            sum -= line[i - half - 1];
        }
        data[i * step] = sum.max(0.0) / wide as f32;
    }
}

/// What [`Canvases::call`] answers.
pub(crate) enum Answer {
    None,
    Flag(bool),
    Number(u32),
    Bytes(Vec<u8>),
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_ne_bytes(*b)).collect()
}

impl Canvases {
    /// Keeps `pixels` as a canvas of the page. 0 when there is no room.
    pub(crate) fn keep(&mut self, pixels: Pixels, tainted: bool) -> u32 {
        let id = STORE.with_borrow_mut(|store| store.add(pixels, tainted));
        if id != 0 {
            self.own.insert(id);
        }
        id
    }

    /// Does what the page asks of the canvas `id`. `n` holds numbers, and the lists of numbers
    /// (a shape, what it is filled with, how the context stands) come as the bytes of floats.
    pub(crate) fn call(&mut self, action: &str, id: u32, lists: [&[u8]; 3], n: [f64; 4]) -> Answer {
        if !matches!(action, "new" | "decode" | "hit" | "hitline") && !self.own.contains(&id) {
            return Answer::None;
        }
        let side = |n: f64| n.clamp(0.0, f64::from(u32::MAX)) as u32;
        let flag = n[0] != 0.0;
        let user = n[1] != 0.0;
        match action {
            "new" => {
                let (width, height) = (side(n[0]), side(n[1]));
                let Some(bytes) = bytes_for(width, height) else { return Answer::Number(0) };
                return Answer::Number(self.keep(Pixels { width, height, rgba: vec![0; bytes] }, false));
            }
            "decode" => {
                let pixels = self.backend.as_ref().and_then(|backend| backend.decode(lists[0]));
                return Answer::Number(pixels.map_or(0, |pixels| self.keep(pixels, false)));
            }
            "free" => {
                self.own.remove(&id);
                STORE.with_borrow_mut(|store| store.free(id));
                return Answer::None;
            }
            "copy" => {
                let source = STORE.with_borrow(|store| store.surfaces.get(&id).map(|s| (Pixels::clone(&s.pixels), s.tainted)));
                return Answer::Number(source.map_or(0, |(pixels, tainted)| self.keep(pixels, tainted)));
            }
            "put" => {
                put(id, lists[0], &floats(lists[1]));
                return Answer::None;
            }
            _ => {}
        }
        let [a, b, c] = lists.map(floats);
        STORE.with_borrow_mut(|store| {
            match action {
                "size" => return Answer::Flag(store.resize(id, side(n[0]), side(n[1]))),
                "sides" => return store.surfaces.get(&id).map_or(Answer::None, |s| Answer::Bytes([s.pixels.width.to_le_bytes(), s.pixels.height.to_le_bytes()].concat())),
                "wipe" => {
                    if let Some(surface) = store.surfaces.get_mut(&id) {
                        Arc::make_mut(&mut surface.pixels).rgba.fill(0);
                        surface.tainted = false;
                    }
                }
                "show" => {
                    store.shown.insert(side(n[0]) as usize, id);
                }
                "save" => {
                    if let Some(surface) = store.surfaces.get_mut(&id) {
                        surface.saved.push(surface.clip.clone());
                    }
                }
                "restore" => {
                    if let Some(surface) = store.surfaces.get_mut(&id)
                        && let Some(clip) = surface.saved.pop()
                    {
                        surface.clip = clip;
                    }
                }
                "clip" => store.clip(id, &raster::flatten(&a, &IDENTITY), flag),
                "clear" => {
                    if let (Some(look), Some(area)) = (Look::read(&c), a.first_chunk())
                        && !store.wipe(id, *area, &look.matrix)
                    {
                        let shape = raster::flatten(&rect(*area), &look.matrix);
                        let look = Look { alpha: 1.0, shadow: [0.0; 4], mix: Mix::DestinationOut, ..look };
                        store.paint(id, &shape, false, &Ink::Solid([0.0, 0.0, 0.0, 1.0]), &look, false);
                    }
                }
                "fill" => {
                    if let Some(look) = Look::read(&c)
                        && let Some((ink, tainted)) = store.ink(&b, &look)
                    {
                        let shape = raster::flatten(&a, if user { &look.matrix } else { &IDENTITY });
                        store.paint(id, &shape, flag, &ink, &look, tainted);
                    }
                }
                "stroke" => {
                    if let Some(look) = Look::read(&c)
                        && let Some((ink, tainted)) = store.ink(&b, &look)
                        && let Some(shape) = look.stroked(&a, user)
                    {
                        store.paint(id, &shape, false, &ink, &look, tainted);
                    }
                }
                "draw" => {
                    if let (Some(look), Some(&[sx, sy, sw, sh, x, y, w, h])) = (Look::read(&c), a.first_chunk()) {
                        store.draw(id, side(n[0]), [sx, sy, sw, sh], [x, y, w, h], &look);
                    }
                }
                "get" => return store.surfaces.get(&id).filter(|s| !s.tainted).map_or(Answer::None, |s| Answer::Bytes(get(&s.pixels, n))),
                "png" => return store.surfaces.get(&id).filter(|s| !s.tainted).and_then(|s| png(&s.pixels)).map_or(Answer::None, Answer::Bytes),
                "readable" => return Answer::Flag(store.surfaces.get(&id).is_some_and(|s| !s.tainted)),
                "hit" => return Answer::Flag(raster::holds(&raster::flatten(&a, &IDENTITY), flag, [n[2] as f32, n[3] as f32])),
                "hitline" => {
                    let shape = Look::read(&c).and_then(|look| look.stroked(&a, false));
                    return Answer::Flag(shape.is_some_and(|shape| raster::holds(&shape, false, [n[2] as f32, n[3] as f32])));
                }
                _ => {}
            }
            Answer::None
        })
    }
}

/// The pixels from (x, y), `w` by `h` of them; those outside the canvas are clear.
fn get(pixels: &Pixels, [x, y, w, h]: [f64; 4]) -> Vec<u8> {
    let (x, y, w, h) = (x as i64, y as i64, w.max(0.0) as usize, h.max(0.0) as usize);
    let Some(bytes) = w.checked_mul(h).and_then(|n| n.checked_mul(4)).filter(|bytes| *bytes <= MOST_ONE) else { return Vec::new() };
    let mut out = vec![0; bytes];
    let (width, height) = (i64::from(pixels.width), i64::from(pixels.height));
    let (from, to) = (x.clamp(0, width), x.saturating_add(w as i64).clamp(0, width));
    if from < to {
        for (row, line) in (y..).zip(out.chunks_mut(w * 4)).filter(|(row, _)| (0..height).contains(row)) {
            let at = ((row * width + from) * 4) as usize;
            let long = ((to - from) * 4) as usize;
            let into = ((from - x) * 4) as usize;
            line[into..into + long].copy_from_slice(&pixels.rgba[at..at + long]);
        }
    }
    out
}

/// Puts an image's bytes on a canvas. `n`: its width and height, where it goes, and the part of it
/// that is used (left, top, width and height).
fn put(id: u32, bytes: &[u8], n: &[f32]) {
    let &[w, h, x, y, dx, dy, dw, dh] = n else { return };
    let (w, h, x, y) = (w as i64, h as i64, x as i64, y as i64);
    if w <= 0 || h <= 0 || (w * h * 4) as usize > bytes.len() {
        return;
    }
    let (left, top) = ((dx as i64).clamp(0, w), (dy as i64).clamp(0, h));
    let (right, bottom) = (((dx + dw) as i64).clamp(0, w), ((dy + dh) as i64).clamp(0, h));
    STORE.with_borrow_mut(|store| {
        let Some(surface) = store.surfaces.get_mut(&id) else { return };
        let (width, height) = (i64::from(surface.pixels.width), i64::from(surface.pixels.height));
        let (left, right) = (left.max(-x), right.min(width - x));
        let (top, bottom) = (top.max(-y), bottom.min(height - y));
        if left >= right || top >= bottom {
            return;
        }
        let rgba = &mut Arc::make_mut(&mut surface.pixels).rgba;
        let long = ((right - left) * 4) as usize;
        for row in top..bottom {
            let from = ((row * w + left) * 4) as usize;
            let to = (((row + y) * width + left + x) * 4) as usize;
            rgba[to..to + long].copy_from_slice(&bytes[from..from + long]);
        }
    });
}

/// Encodes a PNG file. `None` for a canvas without a pixel.
fn png(pixels: &Pixels) -> Option<Vec<u8>> {
    use std::io::Write;
    if pixels.rgba.is_empty() {
        return None;
    }
    let line = pixels.width as usize * 4;
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut row = vec![0u8; line + 1];
    // Each byte less the one of the pixel before.
    row[0] = 1;
    for source in pixels.rgba.chunks_exact(line) {
        for (i, byte) in source.iter().enumerate() {
            row[i + 1] = byte.wrapping_sub(if i < 4 { 0 } else { source[i - 4] });
        }
        packed.write_all(&row).ok()?;
    }
    let packed = packed.finish().ok()?;
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |name: &[u8; 4], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let mut sum = flate2::Crc::new();
        for part in [name.as_slice(), data] {
            sum.update(part);
            out.extend(part);
        }
        out.extend(sum.sum().to_be_bytes());
    };
    let mut head = Vec::with_capacity(13);
    head.extend(pixels.width.to_be_bytes());
    head.extend(pixels.height.to_be_bytes());
    head.extend([8, 6, 0, 0, 0]);
    chunk(b"IHDR", &head);
    chunk(b"IDAT", &packed);
    chunk(b"IEND", &[]);
    Some(out)
}

/// Gives the canvases among `items` their pixels as they are now.
pub(crate) fn fill_in(items: &mut [DisplayItem]) {
    STORE.with_borrow(|store| {
        if store.shown.is_empty() {
            return;
        }
        for item in items {
            if let DisplayItem::Canvas { node, pixels, .. } = item {
                *pixels = store.shown.get(node).and_then(|id| store.surfaces.get(id)).map(|surface| Arc::clone(&surface.pixels)).filter(|pixels| !pixels.rgba.is_empty());
            }
        }
    });
}

#[cfg(all(test, feature = "liora"))]
mod tests;
