//! Scan conversion without anti-aliasing: fills, strokes and clips.
//!
//! A pixel is marked when its square overlaps the shape, however little (ISO 32000-1 10.6.5), so a
//! rule thinner than a pixel is never lost between pixel centres. The marked pixels are those a
//! boundary segment passes through and those whose centre is inside; a square that is neither is
//! outside. An edge that lies exactly on a pixel boundary does not spill into the next pixel: a
//! rectangle from 10 to 20 marks pixels 10 to 19.
//!
//! Where the boundary runs back along itself on a pixel boundary (a rectangle of height 0, a line,
//! a spur) there may be no inside on either side, so those parts mark the pixel to the right of or
//! below them, and so does a point. With an inside on both sides that pixel is marked anyway. On
//! the far edge of the clip that pixel is outside, so they mark the last one inside.

use super::{Flow, Meter};
use crate::image::Rect;
use crate::render::page::{Point, Subpath, path_points};
use pdf::{Held, Mem};
use std::rc::Rc;

/// Device coordinates are rounded to 1/65536 pixel, so that the rounding of the page transform
/// does not push an edge over a pixel boundary.
const GRID: f64 = 65536.0;

/// `v` on the [`GRID`].
pub(super) fn snap(v: f64) -> f64 {
    (v * GRID).round() / GRID
}

fn snap_point(p: &Point) -> Point {
    Point {
        x: snap(p.x),
        y: snap(p.y),
    }
}

/// The half-open range of pixels that `a..b` (in either order) overlaps. `thin` gives a range on a
/// pixel boundary one pixel instead of none.
pub(super) fn cells(a: f64, b: f64, thin: bool) -> (i64, i64) {
    let lo = a.min(b).floor() as i64;
    let hi = a.max(b).ceil() as i64;
    (lo, if thin { hi.max(lo + 1) } else { hi })
}

/// One segment, `a` above `b`.
#[derive(Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
    /// 1 when the segment ran downward, else -1.
    dir: i64,
    /// The first and the last pixel row it touches.
    first: i64,
    last: i64,
    /// Marks a pixel even without width, and counts for no inside.
    thin: bool,
}

/// A segment on a pixel boundary: it runs from `lo` to `hi` along the line `at`.
#[derive(Clone, Copy)]
struct Line {
    horizontal: bool,
    at: f64,
    lo: f64,
    hi: f64,
    forward: bool,
}

impl Line {
    fn of(a: Point, b: Point) -> Option<Line> {
        let (horizontal, at, from, to) = if a.y == b.y && a.y.fract() == 0.0 {
            (true, a.y, a.x, b.x)
        } else if a.x == b.x && a.x.fract() == 0.0 {
            (false, a.x, a.y, b.y)
        } else {
            return None;
        };
        Some(Line {
            horizontal,
            at,
            lo: from.min(to),
            hi: from.max(to),
            forward: from < to,
        })
    }
}

impl Edge {
    fn new(p: Point, q: Point, thin: bool) -> Edge {
        let (a, b, dir) = if p.y <= q.y { (p, q, 1) } else { (q, p, -1) };
        let (first, end) = cells(a.y, b.y, true);
        Edge {
            a,
            b,
            dir,
            first,
            last: end - 1,
            thin,
        }
    }

    /// Moves a thin segment that lies on the far edge of `clip` onto the last pixel inside.
    fn pull_inside(&mut self, clip: &Clip) {
        if self.a.x == clip.x1 as f64 && self.b.x == self.a.x {
            self.a.x -= 1.0;
            self.b.x -= 1.0;
        }
        if self.a.y == clip.y1 as f64 && self.b.y == self.a.y {
            self.a.y -= 1.0;
            self.b.y -= 1.0;
            self.first -= 1;
            self.last -= 1;
        }
    }

    /// The x where the segment crosses `y`, held to its ends.
    fn x_at(&self, y: f64) -> f64 {
        let (a, b) = (self.a, self.b);
        if y <= a.y {
            a.x
        } else if y >= b.y {
            b.x
        } else {
            a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y)
        }
    }
}

/// Adds the edges of one subpath, closed as every fill closes it, at most one per point, and its
/// segments on pixel boundaries to `lines`.
fn add_edges(edges: &mut Vec<Edge>, lines: &mut Vec<Line>, pts: &[Point]) {
    // A lone `m` paints nothing (ISO 32000-1 8.5.3.3).
    let [first, _, ..] = pts else {
        return;
    };
    let ring = || {
        let next = pts.iter().cycle().skip(1);
        pts.iter()
            .zip(next)
            .map(|(a, b)| (snap_point(a), snap_point(b)))
    };
    for (a, b) in ring().filter(|(a, b)| a != b) {
        lines.extend(Line::of(a, b));
        // A horizontal edge on a pixel boundary crosses no row.
        if a.y != b.y || a.y.fract() != 0.0 {
            edges.push(Edge::new(a, b, false));
        }
    }
    if ring().all(|(a, b)| a == b) {
        let o = snap_point(first);
        edges.push(Edge::new(o, o, true));
    }
}

/// Adds a thin edge for every part of `lines` that a segment of the other direction runs along.
fn add_retraced(edges: &mut Vec<Edge>, lines: &mut [Line]) {
    lines.sort_unstable_by(|a, b| {
        a.horizontal
            .cmp(&b.horizontal)
            .then(a.at.total_cmp(&b.at))
            .then(a.lo.total_cmp(&b.lo))
    });
    for group in lines.chunk_by(|a, b| a.horizontal == b.horizontal && a.at == b.at) {
        // How far the segments so far reach, backward and forward.
        let mut reach = [f64::NEG_INFINITY; 2];
        for l in group {
            let hi = l.hi.min(reach[usize::from(!l.forward)]);
            if l.lo < hi {
                let point = |v: f64| {
                    let (x, y) = if l.horizontal { (v, l.at) } else { (l.at, v) };
                    Point { x, y }
                };
                edges.push(Edge::new(point(l.lo), point(hi), true));
            }
            let own = &mut reach[usize::from(l.forward)];
            *own = own.max(l.hi);
        }
    }
}

/// Calls `mark(meter, y, x0, x1)` for the pixels of `subs` inside the bounds of `clip` (not its
/// mask). A pixel can be marked more than once.
pub(super) fn scan(
    subs: &[Subpath],
    even_odd: bool,
    clip: &Clip,
    meter: &mut Meter<'_>,
    mem: &Mem,
    mut mark: impl FnMut(&mut Meter<'_>, i64, i64, i64) -> Flow<()>,
) -> Flow<()> {
    // Clipped away entirely: nothing of it is visible.
    if clip.is_empty() {
        return Ok(());
    }
    let n = path_points(subs);
    let count = usize::try_from(n).unwrap_or(0);
    // Two edges to a point at most: its own, and one for what of it is run back along.
    let edge = size_of::<Edge>() + size_of::<&Edge>() + size_of::<(f64, i64)>();
    let each = 2 * edge + size_of::<Line>();
    let _held = mem.charge((count as u64).saturating_mul(each as u64))?;
    meter.charge(n)?;

    let mut edges = Vec::new();
    edges.try_reserve_exact(count.saturating_mul(2))?;
    let mut lines = Vec::new();
    lines.try_reserve_exact(count)?;
    for s in subs {
        add_edges(&mut edges, &mut lines, &s.pts);
    }
    add_retraced(&mut edges, &mut lines);
    for e in edges.iter_mut().filter(|e| e.thin) {
        e.pull_inside(clip);
    }
    edges.retain(|e| e.last >= clip.y0 && e.first < clip.y1);
    edges.sort_unstable_by_key(|e| e.first);
    let top = edges.first().map_or(0, |e| e.first).max(clip.y0);
    let bottom = edges.iter().map(|e| e.last + 1).max().unwrap_or(0);

    let mut active: Vec<&Edge> = Vec::new();
    active.try_reserve_exact(edges.len())?;
    let mut crossings: Vec<(f64, i64)> = Vec::new();
    crossings.try_reserve_exact(edges.len())?;
    let mut waiting = edges.iter().peekable();
    for y in top..bottom.min(clip.y1) {
        while let Some(e) = waiting.next_if(|e| e.first <= y) {
            active.push(e);
        }
        active.retain(|e| e.last >= y);
        meter.charge(active.len() as i64 + 1)?;

        let above = y as f64;
        let centre = above + 0.5;
        crossings.clear();
        for e in &active {
            let run = cells(e.x_at(above), e.x_at(above + 1.0), e.thin);
            span(clip, meter, &mut mark, y, run)?;
            if !e.thin && e.a.y <= centre && centre < e.b.y {
                crossings.push((e.x_at(centre), e.dir));
            }
        }
        crossings.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut winding = 0;
        for w in crossings.windows(2) {
            let &[(x0, dir), (x1, _)] = w else {
                continue;
            };
            winding += if even_odd { 1 } else { dir };
            let inside = if even_odd {
                winding % 2 != 0
            } else {
                winding != 0
            };
            if inside {
                let run = ((x0 - 0.5).ceil() as i64, (x1 - 0.5).ceil() as i64);
                span(clip, meter, &mut mark, y, run)?;
            }
        }
    }
    Ok(())
}

/// Marks the part of `run` inside the bounds of `clip`, charged first.
fn span(
    clip: &Clip,
    meter: &mut Meter<'_>,
    mark: &mut impl FnMut(&mut Meter<'_>, i64, i64, i64) -> Flow<()>,
    y: i64,
    run: (i64, i64),
) -> Flow<()> {
    let (x0, x1) = (run.0.max(clip.x0), run.1.min(clip.x1));
    if x0 < x1 {
        meter.charge(x1 - x0)?;
        mark(meter, y, x0, x1)?;
    }
    Ok(())
}

/// The current clip: a pixel rectangle, and a mask when the clip path is not a rectangle.
#[derive(Clone)]
pub(super) struct Clip {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
    /// Covers at least the rectangle.
    mask: Option<Rc<Mask>>,
}

struct Mask {
    x0: i64,
    y0: i64,
    width: i64,
    on: Vec<bool>,
    _held: Held,
}

impl Mask {
    /// The cells `x0..x1` of row `y`.
    fn range(&self, y: i64, x0: i64, x1: i64) -> Option<std::ops::Range<usize>> {
        let start = (y - self.y0) * self.width + (x0 - self.x0);
        let end = start + (x1 - x0);
        Some(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    }
}

impl Clip {
    /// The whole canvas.
    pub(super) fn new(width: i64, height: i64) -> Clip {
        Clip::of(&Rect::new(0, 0, width, height))
    }

    /// The pixels of `r`.
    pub(super) fn of(r: &Rect) -> Clip {
        let Rect { x0, y0, x1, y1 } = *r;
        Clip {
            x0,
            y0,
            x1,
            y1,
            mask: None,
        }
    }

    /// The rectangle: its first column and row, and the ones past its last.
    pub(super) fn bounds(&self) -> (i64, i64, i64, i64) {
        (self.x0, self.y0, self.x1, self.y1)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    /// Narrows the rectangle to the columns `x` and the rows `y`.
    fn narrow(&mut self, x: (i64, i64), y: (i64, i64)) {
        self.x0 = self.x0.max(x.0);
        self.x1 = self.x1.min(x.1);
        self.y0 = self.y0.max(y.0);
        self.y1 = self.y1.min(y.1);
    }

    /// Which of the pixels `x0..x1` of row `y`, all inside the rectangle, are visible; `None` for
    /// all of them.
    pub(super) fn row(&self, y: i64, x0: i64, x1: i64) -> Option<&[bool]> {
        let m = self.mask.as_ref()?;
        let cells = m.range(y, x0, x1).and_then(|r| m.on.get(r));
        Some(cells.unwrap_or(&[]))
    }

    /// This clip intersected with the pixels of `subs`.
    pub(super) fn intersect(
        &self,
        subs: &[Subpath],
        even_odd: bool,
        meter: &mut Meter<'_>,
        mem: &Mem,
    ) -> Flow<Clip> {
        let mut new = self.clone();
        if let Some((x, y)) = pixel_rect(subs) {
            new.narrow(x, y);
            return Ok(new);
        }
        meter.charge(path_points(subs))?;
        let drawn = subs.iter().filter(|s| s.pts.len() > 1);
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in drawn.flat_map(|s| &s.pts) {
            let p = snap_point(p);
            lo = [lo[0].min(p.x), lo[1].min(p.y)];
            hi = [hi[0].max(p.x), hi[1].max(p.y)];
        }
        // A pixel more on each side: a part without area can lie on the edge of the box, and on
        // the far edge of the clip it marks the pixel before. The mask holds only what is marked.
        let pad = |axis: usize| cells(lo[axis] - 1.0, hi[axis] + 1.0, false);
        new.narrow(pad(0), pad(1));
        if new.is_empty() {
            return Ok(new);
        }

        // At most the canvas, which is within `max_raster_pixels`.
        let width = new.x1 - new.x0;
        let area = width * (new.y1 - new.y0);
        // Clearing a byte is far cheaper than painting a pixel.
        meter.charge(area / 8 + 1)?;
        let held = mem.charge(area.unsigned_abs())?;
        let size = usize::try_from(area).unwrap_or(0);
        let mut on = Vec::new();
        on.try_reserve_exact(size)?;
        on.resize(size, false);
        let mut mask = Mask {
            x0: new.x0,
            y0: new.y0,
            width,
            on,
            _held: held,
        };
        scan(subs, even_odd, &new, meter, mem, |_, y, x0, x1| {
            let Some(row) = mask.range(y, x0, x1).and_then(|r| mask.on.get_mut(r)) else {
                return Ok(());
            };
            match self.row(y, x0, x1) {
                None => row.fill(true),
                Some(old) => row.iter_mut().zip(old).for_each(|(new, old)| *new = *old),
            }
            Ok(())
        })?;
        new.mask = Some(Rc::new(mask));
        Ok(new)
    }
}

/// The columns and rows of a path that is one upright rectangle. It is the common clip, and
/// needs no mask.
fn pixel_rect(subs: &[Subpath]) -> Option<((i64, i64), (i64, i64))> {
    let mut drawn = subs.iter().filter(|s| s.pts.len() > 1);
    let (Some(s), None) = (drawn.next(), drawn.next()) else {
        return None;
    };
    let corners = match s.pts.as_slice() {
        [a, b, c, d] => [a, b, c, d],
        [a, b, c, d, e] if a == e => [a, b, c, d],
        _ => return None,
    };
    let [a, b, c, d] = corners.map(snap_point);
    // Without area it is scanned like any path, which knows where it goes on the far edge.
    if a.x == c.x || a.y == c.y {
        return None;
    }
    let across = a.y == b.y && b.x == c.x && c.y == d.y && d.x == a.x;
    let along = a.x == b.x && b.y == c.y && c.x == d.x && d.y == a.y;
    (across || along).then(|| (cells(a.x, c.x, false), cells(a.y, c.y, false)))
}
