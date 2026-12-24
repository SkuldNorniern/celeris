//! CSS grid: which lines an item sits between, where items without a place go, and how wide
//! the tracks are. Knows nothing of elements; `flow` lays the items out.

use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;

use super::computed::{GridLine, GridPlacement, Len, Track, Tracks};

/// Further out than any page places items; keeps `grid-row: 100000` from filling the memory.
const FAR: i32 = 5000;

/// The lines of one axis: how many tracks the page made, and the lines' names.
pub struct Lines {
    pub count: usize,
    names: HashMap<Rc<str>, Vec<i32>>,
}

/// A track list with its automatic repetition filled in.
pub struct Explicit {
    pub tracks: Vec<Track>,
    names: Vec<(usize, Rc<str>)>,
    /// The tracks `auto-fit` made, which vanish when they stay empty.
    pub fitted: Range<usize>,
}

impl Explicit {
    /// `room` is the container's size when it is known.
    pub fn of(list: &Tracks, room: Option<f32>, gap: f32) -> Self {
        let mut tracks = list.list.clone();
        let Some(repeat) = &list.auto_repeat else {
            let names = list.names.iter().map(|(at, name, _)| (*at, Rc::clone(name))).collect();
            return Self { tracks, names, fitted: 0..0 };
        };
        let fixed = |track: &Track| match track {
            Track::Fixed(len) => len.resolve(room.unwrap_or(0.0)),
            _ => None,
        };
        let size = |track: &Track| match track {
            Track::MinMax(min, max) => match (fixed(min), fixed(max)) {
                (Some(min), Some(max)) => min.max(max),
                (min, max) => min.or(max).unwrap_or(0.0),
            },
            other => fixed(other).unwrap_or(0.0),
        };
        let unit: f32 = repeat.tracks.iter().map(|track| size(track) + gap).sum();
        let used: f32 = tracks.iter().map(|track| size(track) + gap).sum();
        let times = match room {
            Some(room) if unit > 0.0 => (((room + gap - used + 0.01) / unit).floor().max(1.0) as usize).min(1000),
            _ => 1,
        };
        let each = repeat.tracks.len();
        let added = times * each;
        let at = repeat.at.min(tracks.len());
        let filling = (0..added).map(|i| repeat.tracks[i % each].clone()).collect::<Vec<_>>();
        tracks.splice(at..at, filling);
        let mut names: Vec<(usize, Rc<str>)> = list.names.iter().map(|(line, name, after)| (if *after { line + added } else { *line }, Rc::clone(name))).collect();
        for time in 0..times {
            names.extend(repeat.names.iter().map(|(line, name)| (at + time * each + line, Rc::clone(name))));
        }
        Self { tracks, names, fitted: if repeat.fit { at..at + added } else { 0..0 } }
    }
}

impl Lines {
    /// `areas` are the named areas of the axis, each with its first track and the one after it.
    pub fn new(explicit: &Explicit, area_tracks: usize, areas: &[(&str, Range<usize>)]) -> Self {
        let mut names: HashMap<Rc<str>, Vec<i32>> = HashMap::new();
        for (line, name) in &explicit.names {
            names.entry(Rc::clone(name)).or_default().push(*line as i32);
        }
        for (name, tracks) in areas {
            names.entry(format!("{name}-start").into()).or_default().push(tracks.start as i32);
            names.entry(format!("{name}-end").into()).or_default().push(tracks.end as i32);
        }
        for lines in names.values_mut() {
            lines.sort_unstable();
            lines.dedup();
        }
        Self { count: explicit.tracks.len().max(area_tracks), names }
    }

    /// The line's place, 0 being the first one of the page's; `None` when it has none of its own.
    fn line(&self, line: &GridLine, start: bool) -> Option<i32> {
        let count = self.count as i32;
        Some(match line {
            GridLine::Auto | GridLine::Span(..) => return None,
            GridLine::At(n, None) if *n > 0 => n - 1,
            GridLine::At(n, None) => count + 1 + n,
            GridLine::At(n, Some(name)) => {
                let lines = self.names.get(name).map_or(&[][..], Vec::as_slice);
                let have = lines.len() as i32;
                if *n > 0 {
                    lines.get(*n as usize - 1).copied().unwrap_or(count + n - have)
                } else {
                    usize::try_from(have + n).ok().and_then(|at| lines.get(at).copied()).unwrap_or(have + n)
                }
            }
            GridLine::Named(name) => {
                let edge = format!("{name}-{}", if start { "start" } else { "end" });
                let lines = self.names.get(edge.as_str()).or_else(|| self.names.get(name));
                lines.and_then(|lines| lines.first().copied()).unwrap_or(count + 1)
            }
        }.clamp(-FAR, FAR))
    }

    /// Where an item starts, if the page says so, and how many tracks it covers.
    pub fn place(&self, placement: &GridPlacement) -> (Option<i32>, u32) {
        let span = |n: u32| n.clamp(1, FAR as u32);
        let named = |name: &Option<Rc<str>>| name.as_ref().and_then(|name| self.names.get(name));
        match (self.line(&placement.start, true), self.line(&placement.end, false)) {
            (Some(a), Some(b)) if a != b => (Some(a.min(b)), a.abs_diff(b)),
            (Some(a), Some(_)) => (Some(a), 1),
            (Some(a), None) => (Some(a), match &placement.end {
                GridLine::Span(n, name) => match named(name).and_then(|lines| lines.iter().filter(|line| **line > a).nth(*n as usize - 1)) {
                    Some(line) => line.abs_diff(a),
                    None => span(*n),
                },
                _ => 1,
            }),
            (None, Some(b)) => match &placement.start {
                GridLine::Span(n, name) => match named(name).and_then(|lines| lines.iter().rev().filter(|line| **line < b).nth(*n as usize - 1)) {
                    Some(line) => (Some(*line), line.abs_diff(b)),
                    None => (Some(b - span(*n) as i32), span(*n)),
                },
                _ => (Some(b - 1), 1),
            },
            (None, None) => (None, match (&placement.start, &placement.end) {
                (GridLine::Span(n, _), _) | (_, GridLine::Span(n, _)) => span(*n),
                _ => 1,
            }),
        }
    }
}

/// An item's tracks on both axes: along the flow and across it.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub along: Range<usize>,
    pub across: Range<usize>,
}

pub struct Placed {
    pub spots: Vec<Spot>,
    /// How many tracks come before the page's own, and how many there are in all.
    pub before: (usize, usize),
    pub count: (usize, usize),
}

/// Finds a place for every item. "Along" is the axis items fill first: columns, or rows for
/// `grid-auto-flow: column`.
pub fn place(items: &[((Option<i32>, u32), (Option<i32>, u32))], explicit: (usize, usize), dense: bool) -> Placed {
    let first = |pick: fn(&((Option<i32>, u32), (Option<i32>, u32))) -> Option<i32>| items.iter().filter_map(pick).min().unwrap_or(0).min(0).unsigned_abs() as usize;
    let before = (first(|item| item.0.0), first(|item| item.1.0));
    let start = |line: Option<i32>, before: usize| line.map(|line| (line + before as i32) as usize);
    let mut along = before.0 + explicit.0;
    for ((line, span), _) in items {
        along = along.max(start(*line, before.0).unwrap_or(0) + *span as usize);
    }
    let mut taken: Vec<Vec<bool>> = Vec::new();
    let fits = |taken: &[Vec<bool>], along: &Range<usize>, across: &Range<usize>| {
        across.clone().all(|line| taken.get(line).is_none_or(|line| along.clone().all(|at| !line.get(at).copied().unwrap_or(false))))
    };
    let mut spots: Vec<Option<Spot>> = vec![None; items.len()];
    let take = |taken: &mut Vec<Vec<bool>>, along: Range<usize>, across: Range<usize>| {
        if taken.len() < across.end {
            taken.resize(across.end, Vec::new());
        }
        for line in &mut taken[across.clone()] {
            if line.len() < along.end {
                line.resize(along.end, false);
            }
            line[along.clone()].fill(true);
        }
        Some(Spot { along, across })
    };
    for (spot, (a, b)) in spots.iter_mut().zip(items) {
        if let (Some(a0), Some(b0)) = (start(a.0, before.0), start(b.0, before.1)) {
            *spot = take(&mut taken, a0..a0 + a.1 as usize, b0..b0 + b.1 as usize);
        }
    }
    // Then those whose line across is known, in its first gap.
    for (spot, (a, b)) in spots.iter_mut().zip(items) {
        if let (None, Some(b0)) = (a.0, start(b.0, before.1)) {
            let across = b0..b0 + b.1 as usize;
            let a0 = (0..).find(|at| fits(&taken, &(*at..at + a.1 as usize), &across)).unwrap_or(0);
            along = along.max(a0 + a.1 as usize);
            *spot = take(&mut taken, a0..a0 + a.1 as usize, across);
        }
    }
    let mut cursor = (0usize, 0usize);
    for (spot, (a, b)) in spots.iter_mut().zip(items).filter(|(spot, _)| spot.is_none()) {
        let (wide, high) = (a.1 as usize, b.1 as usize);
        if dense {
            cursor = (0, 0);
        }
        if let Some(a0) = start(a.0, before.0) {
            if a0 < cursor.0 {
                cursor.1 += 1;
            }
            cursor.0 = a0;
            while !fits(&taken, &(a0..a0 + wide), &(cursor.1..cursor.1 + high)) {
                cursor.1 += 1;
            }
        } else {
            while cursor.0 + wide > along || !fits(&taken, &(cursor.0..cursor.0 + wide), &(cursor.1..cursor.1 + high)) {
                cursor.0 += 1;
                if cursor.0 + wide > along {
                    cursor = (0, cursor.1 + 1);
                }
            }
        }
        *spot = take(&mut taken, cursor.0..cursor.0 + wide, cursor.1..cursor.1 + high);
        cursor.0 += wide;
    }
    let count = (along, taken.len().max(before.1 + explicit.1));
    Placed { spots: spots.into_iter().flatten().collect(), before, count }
}

/// All tracks of an axis: the page's own, with `auto` ones around them as items need.
pub fn all_tracks(explicit: &[Track], auto: &[Track], before: usize, count: usize) -> Vec<Track> {
    let auto = if auto.is_empty() { &[Track::Auto][..] } else { auto };
    (0..count)
        .map(|i| match i.checked_sub(before) {
            Some(own) if own < explicit.len() => explicit[own].clone(),
            Some(own) => auto[(own - explicit.len()) % auto.len()].clone(),
            None => auto[(auto.len() - (before - i) % auto.len()) % auto.len()].clone(),
        })
        .collect()
}

/// What is asked of an item: its least size in a track that may get smaller than its content,
/// the size of its content squeezed, and the size its content wants.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Least,
    Min,
    Max,
}

pub struct Axis<'a> {
    pub tracks: &'a [Track],
    /// Empty `auto-fit` tracks: no size and no gap.
    pub collapsed: &'a [bool],
    pub gap: f32,
    /// The container's size, when it is known.
    pub room: Option<f32>,
    /// The least size of a container that takes its size from the tracks.
    pub floor: f32,
    /// Only what the content wants is asked for: `fr` tracks do not fill the room.
    pub measure: bool,
    /// `auto` tracks share what is left.
    pub stretch: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Size {
    Fixed(f32),
    Min,
    Max,
    Auto,
    Fit(f32),
    Flex(f32),
}

struct Sized {
    base: f32,
    /// `None` while nothing limits it.
    limit: Option<f32>,
    min: Size,
    max: Size,
}

impl Sized {
    fn flex(&self) -> f32 {
        if let Size::Flex(flex) = self.max { flex } else { 0.0 }
    }

    fn is_flexible(&self) -> bool {
        matches!(self.max, Size::Flex(_))
    }
}

impl Axis<'_> {
    fn fixed(&self, len: Len) -> Option<f32> {
        if self.room.is_none() && len.has_percent() { None } else { len.resolve(self.room.unwrap_or(0.0)).map(|size| size.max(0.0)) }
    }

    fn functions(&self, track: &Track) -> (Size, Size) {
        let one = |track: &Track| match track {
            Track::Fixed(len) => self.fixed(*len).map_or(Size::Auto, Size::Fixed),
            Track::Fr(flex) => Size::Flex(*flex),
            Track::MinContent => Size::Min,
            Track::MaxContent => Size::Max,
            Track::Fit(len) => self.fixed(*len).map_or(Size::Auto, Size::Fit),
            Track::Auto | Track::MinMax(..) => Size::Auto,
        };
        let (min, max) = match track {
            Track::MinMax(min, max) => (one(min), one(max)),
            other => (one(other), one(other)),
        };
        (if matches!(min, Size::Flex(_) | Size::Fit(_)) { Size::Auto } else { min }, max)
    }

    fn gaps(&self, tracks: Range<usize>) -> f32 {
        self.gap * self.collapsed[tracks].iter().filter(|gone| !**gone).count().saturating_sub(1) as f32
    }

    /// The size of every track, for items over `spans` that answer `wants`.
    pub fn sizes(&self, spans: &[Range<usize>], wants: &dyn Fn(usize, Want) -> f32) -> Vec<f32> {
        let mut tracks: Vec<Sized> = self.tracks.iter().zip(self.collapsed).map(|(track, gone)| {
            let (min, max) = if *gone { (Size::Fixed(0.0), Size::Fixed(0.0)) } else { self.functions(track) };
            let base = if let Size::Fixed(size) = min { size } else { 0.0 };
            let limit = if let Size::Fixed(size) = max { Some(size.max(base)) } else { None };
            Sized { base, limit, min, max }
        }).collect();
        let mut order: Vec<usize> = (0..spans.len()).collect();
        order.sort_by_key(|item| spans[*item].len());
        for &item in &order {
            let span = spans[item].clone();
            if tracks[span.clone()].iter().any(Sized::is_flexible) {
                continue;
            }
            if span.len() == 1 {
                let track = &mut tracks[span.start];
                let base = match track.min {
                    Size::Min => wants(item, Want::Min),
                    Size::Max => wants(item, Want::Max),
                    Size::Auto => match track.max {
                        Size::Fixed(most) => wants(item, Want::Least).min(most),
                        _ => wants(item, Want::Least),
                    },
                    _ => 0.0,
                };
                track.base = track.base.max(base);
                let limit = match track.max {
                    Size::Min => wants(item, Want::Min),
                    Size::Max | Size::Auto => wants(item, Want::Max),
                    Size::Fit(most) => wants(item, Want::Max).min(most),
                    _ => continue,
                };
                track.limit = Some(track.limit.unwrap_or(0.0).max(limit));
                continue;
            }
            let gaps = self.gaps(span.clone());
            let open: Vec<usize> = span.clone().filter(|i| !matches!(tracks[*i].min, Size::Fixed(_))).collect();
            if !open.is_empty() {
                let want = if open.iter().any(|i| tracks[*i].min == Size::Max) { Want::Max } else if open.iter().any(|i| tracks[*i].min == Size::Min) { Want::Min } else { Want::Least };
                let mut extra = wants(item, want) - gaps - tracks[span.clone()].iter().map(|track| track.base).sum::<f32>();
                extra = share(extra, &open, |i| tracks[i].limit.map(|limit| limit - tracks[i].base)).into_iter().fold(extra, |extra, (i, more)| {
                    tracks[i].base += more;
                    extra - more
                });
                if extra > 0.01 {
                    let growing: Vec<usize> = open.iter().copied().filter(|i| !matches!(tracks[*i].max, Size::Fixed(_))).collect();
                    let growing = if growing.is_empty() { &open } else { &growing };
                    for i in growing {
                        tracks[*i].base += extra / growing.len() as f32;
                    }
                }
            }
            let open: Vec<usize> = span.clone().filter(|i| !matches!(tracks[*i].max, Size::Fixed(_))).collect();
            if !open.is_empty() {
                let want = if open.iter().all(|i| tracks[*i].max == Size::Min) { Want::Min } else { Want::Max };
                let extra = wants(item, want) - gaps - tracks[span].iter().map(|track| track.limit.unwrap_or(track.base).max(track.base)).sum::<f32>();
                for i in &open {
                    let track = &mut tracks[*i];
                    let limit = track.limit.unwrap_or(track.base).max(track.base) + extra.max(0.0) / open.len() as f32;
                    track.limit = Some(if let Size::Fit(most) = track.max { limit.min(most.max(track.base)) } else { limit });
                }
            }
        }
        // Items over flexible tracks only push those apart.
        for &item in &order {
            let span = spans[item].clone();
            let flexible: Vec<usize> = span.clone().filter(|i| tracks[*i].is_flexible() && !matches!(tracks[*i].min, Size::Fixed(_))).collect();
            if flexible.is_empty() {
                continue;
            }
            let want = if flexible.iter().any(|i| tracks[*i].min == Size::Max) { Want::Max } else if flexible.iter().any(|i| tracks[*i].min == Size::Min) { Want::Min } else { Want::Least };
            let extra = wants(item, want) - self.gaps(span.clone()) - tracks[span].iter().map(|track| track.base).sum::<f32>();
            if extra > 0.0 {
                let flex: f32 = flexible.iter().map(|i| tracks[*i].flex()).sum();
                for i in &flexible {
                    tracks[*i].base += extra * if flex > 0.0 { tracks[*i].flex() / flex } else { 1.0 / flexible.len() as f32 };
                }
            }
        }
        let gaps = self.gaps(0..tracks.len());
        let total = |tracks: &[Sized]| tracks.iter().map(|track| track.base).sum::<f32>() + gaps;
        for track in &mut tracks {
            track.limit = Some(track.limit.unwrap_or(track.base).max(track.base));
        }
        match self.room {
            None => tracks.iter_mut().filter(|track| !track.is_flexible()).for_each(|track| track.base = track.limit.unwrap_or(track.base)),
            Some(room) => {
                let open: Vec<usize> = (0..tracks.len()).filter(|i| !tracks[*i].is_flexible()).collect();
                for (i, more) in share(room - total(&tracks), &open, |i| Some(tracks[i].limit.unwrap_or(0.0) - tracks[i].base)) {
                    tracks[i].base += more;
                }
            }
        }
        if tracks.iter().any(Sized::is_flexible) {
            let wanted = || {
                let own = tracks.iter().filter(|track| track.is_flexible()).map(|track| track.base / track.flex().max(1.0)).fold(0.0, f32::max);
                spans.iter().enumerate().filter(|(_, span)| tracks[(*span).clone()].iter().any(Sized::is_flexible)).fold(own, |unit, (item, span)| {
                    unit.max(fraction(&tracks[span.clone()], wants(item, Want::Max) - self.gaps(span.clone())))
                })
            };
            let unit = match self.room {
                Some(room) if self.measure => fraction(&tracks, room - gaps).min(wanted()),
                Some(room) => fraction(&tracks, room - gaps),
                None => {
                    let unit = wanted();
                    let grown: f32 = tracks.iter().map(|track| track.base.max(unit * track.flex())).sum::<f32>() + gaps;
                    if grown < self.floor { fraction(&tracks, self.floor - gaps).max(unit) } else { unit }
                }
            };
            for track in &mut tracks {
                track.base = track.base.max(unit * track.flex());
            }
        }
        if self.stretch && !self.measure {
            let free = self.room.unwrap_or(self.floor) - total(&tracks);
            let open = tracks.iter().filter(|track| track.max == Size::Auto).count();
            if free > 0.0 && open > 0 {
                tracks.iter_mut().filter(|track| track.max == Size::Auto).for_each(|track| track.base += free / open as f32);
            }
        }
        tracks.into_iter().map(|track| track.base).collect()
    }
}

/// Shares `extra` equally among the `open` tracks, none taking more than it has `room` for
/// (`None` is without end).
fn share(extra: f32, open: &[usize], room: impl Fn(usize) -> Option<f32>) -> Vec<(usize, f32)> {
    let mut out: Vec<(usize, f32)> = open.iter().map(|i| (*i, 0.0)).collect();
    let mut left = extra;
    while left > 0.01 {
        let most = |(i, got): &(usize, f32)| room(*i).map_or(f32::INFINITY, |room| room - got);
        let count = out.iter().filter(|track| most(track) > 0.01).count();
        if count == 0 {
            break;
        }
        let each = left / count as f32;
        for track in &mut out {
            let more = each.min(most(track)).max(0.0);
            track.1 += more;
            left -= more;
        }
    }
    out
}

/// The size of `1fr` when `tracks` fill `room`; a track larger than its share keeps its size.
fn fraction(tracks: &[Sized], room: f32) -> f32 {
    let mut kept: Vec<bool> = tracks.iter().map(|track| !track.is_flexible()).collect();
    loop {
        let (mut left, mut flex) = (room, 0.0);
        for (track, kept) in tracks.iter().zip(&kept) {
            if *kept { left -= track.base } else { flex += track.flex() }
        }
        let unit = left.max(0.0) / flex.max(1.0);
        let mut again = false;
        for (track, kept) in tracks.iter().zip(&mut kept).filter(|(_, kept)| !**kept) {
            if track.base > unit * track.flex() + 0.001 {
                *kept = true;
                again = true;
            }
        }
        if !again {
            return unit;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(tracks: &[Track], room: Option<f32>, items: &[(Range<usize>, f32, f32)]) -> Vec<f32> {
        let collapsed = vec![false; tracks.len()];
        let spans: Vec<Range<usize>> = items.iter().map(|item| item.0.clone()).collect();
        Axis { tracks, collapsed: &collapsed, gap: 10.0, room, floor: 0.0, measure: false, stretch: true }
            .sizes(&spans, &|item, want| if want == Want::Max { items[item].2 } else { items[item].1 })
    }

    fn px(size: f32) -> Track {
        Track::Fixed(Len::px(size))
    }

    #[test]
    fn tracks_share_the_room() {
        assert_eq!(sizes(&[px(50.0), Track::Fr(1.0), Track::Fr(2.0)], Some(370.0), &[]), [50.0, 100.0, 200.0]);
        // A word wider than its share keeps its width.
        assert_eq!(sizes(&[Track::Fr(1.0), Track::Fr(1.0)], Some(210.0), &[(0..1, 150.0, 400.0)]), [150.0, 50.0]);
        let zero = || Track::MinMax(Box::new(px(0.0)), Box::new(Track::Fr(1.0)));
        assert_eq!(sizes(&[zero(), zero()], Some(210.0), &[(0..1, 150.0, 400.0)]), [100.0, 100.0]);
        // `auto` takes what its content wants, then the rest.
        assert_eq!(sizes(&[Track::Auto, Track::Auto], Some(210.0), &[(0..1, 20.0, 60.0), (1..2, 20.0, 40.0)]), [110.0, 90.0]);
        assert_eq!(sizes(&[Track::Auto, Track::Fr(1.0)], Some(210.0), &[(0..1, 20.0, 60.0)]), [60.0, 140.0]);
        // Without a size of its own the grid is as large as its content.
        assert_eq!(sizes(&[Track::Fr(1.0), Track::Fr(2.0)], None, &[(0..1, 10.0, 30.0), (1..2, 10.0, 100.0)]), [50.0, 100.0]);
        // An item over two tracks widens them both.
        assert_eq!(sizes(&[Track::MinContent, Track::MinContent], Some(500.0), &[(0..2, 110.0, 300.0)]), [50.0, 50.0]);
        assert_eq!(sizes(&[Track::Fit(Len::px(80.0)), Track::Fr(1.0)], Some(210.0), &[(0..1, 20.0, 300.0)]), [80.0, 120.0]);
    }

    #[test]
    fn items_find_their_places() {
        let auto = (None, 1);
        let spots = |items: &[((Option<i32>, u32), (Option<i32>, u32))], dense| {
            place(items, (3, 0), dense).spots.iter().map(|spot| (spot.along.start, spot.across.start)).collect::<Vec<_>>()
        };
        assert_eq!(spots(&[(auto, auto), ((None, 3), auto), (auto, auto)], false), [(0, 0), (0, 1), (0, 2)]);
        assert_eq!(spots(&[(auto, auto), ((None, 3), auto), (auto, auto)], true), [(0, 0), (0, 1), (1, 0)]);
        assert_eq!(spots(&[(auto, auto), ((Some(0), 1), (Some(0), 1)), (auto, (Some(0), 1))], false), [(2, 0), (0, 0), (1, 0)]);
        let placed = place(&[((Some(-1), 1), auto), ((Some(4), 2), auto)], (3, 0), false);
        assert_eq!((placed.before.0, placed.count), (1, (7, 1)));
    }
}
