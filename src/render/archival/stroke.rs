//! Strokes (ISO 32000-1 8.4.3 and 8.5.3.2), under the scan rule of fills.
//!
//! A stroke is cut into simple pieces: the body of each segment or dash, the joins and the caps.
//! Every piece is scanned by itself in the one opaque colour, so the ink is the union of them and
//! no overlap punches a hole. A colour that is not opaque would need that union as a mask first.
//!
//! The pen is a circle in user space. Directions, lengths and corners are worked out there and
//! only offsets go through the CTM, so a CTM that stretches or shears does the same to the pen.

use super::{Flow, MAX_COORDINATE, refuse};
use crate::content::Matrix;
use crate::limits::check;
use crate::render::page::{Point, Subpath};
use pdf::{Held, Mem};
use std::f64::consts::{FRAC_PI_2, PI};
use std::rc::Rc;

/// How far the sides of a round join or cap may lie inside the circle, in pixels.
const ARC_TOL: f64 = 0.05;

/// The sine of the turn below which two directions are the same or opposite.
const PARALLEL: f64 = 1e-9;

/// The part of a segment by which a dash may miss its end and still stop there: the lengths went
/// through the page transform and back.
const DASH_SLACK: f64 = 1e-9;

#[derive(Clone, Copy, PartialEq)]
enum Cap {
    Butt,
    Round,
    Square,
}

#[derive(Clone, Copy, PartialEq)]
enum Join {
    Miter,
    Round,
    Bevel,
}

/// The stroke parameters of the graphics state.
#[derive(Clone)]
pub(super) struct Pen {
    width: f64,
    cap: Cap,
    join: Join,
    miter_limit: f64,
    /// `None` for a solid line.
    dash: Option<Rc<Dash>>,
}

/// A dash pattern, and where in it every subpath starts.
struct Dash {
    /// Dashes and gaps in turn. With an odd count they swap roles on every pass.
    lens: Vec<f64>,
    /// The element, counted over two passes, so that an even one is a dash.
    index: usize,
    /// What is left of that element.
    left: f64,
    _held: Held,
}

impl Pen {
    /// The one a page starts with (ISO 32000-1 table 52).
    pub(super) fn initial() -> Pen {
        Pen {
            width: 1.0,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 10.0,
            dash: None,
        }
    }

    /// `w` and `/LW`.
    pub(super) fn set_width(&mut self, v: f64) -> Flow<()> {
        if v < 0.0 {
            return refuse("line-style");
        }
        self.width = v;
        Ok(())
    }

    /// `J` and `/LC`.
    pub(super) fn set_cap(&mut self, v: f64) -> Flow<()> {
        self.cap = match v {
            0.0 => Cap::Butt,
            1.0 => Cap::Round,
            2.0 => Cap::Square,
            _ => return refuse("line-style"),
        };
        Ok(())
    }

    /// `j` and `/LJ`.
    pub(super) fn set_join(&mut self, v: f64) -> Flow<()> {
        self.join = match v {
            0.0 => Join::Miter,
            1.0 => Join::Round,
            2.0 => Join::Bevel,
            _ => return refuse("line-style"),
        };
        Ok(())
    }

    /// `M` and `/ML`. No miter is shorter than the line is wide, so a limit below 1 bevels all.
    pub(super) fn set_miter_limit(&mut self, v: f64) -> Flow<()> {
        if v < 0.0 {
            return refuse("line-style");
        }
        self.miter_limit = v;
        Ok(())
    }

    /// `d` and `/D`: the dash array and the phase.
    pub(super) fn set_dash(&mut self, lens: Vec<f64>, phase: f64, mem: &Mem) -> Flow<()> {
        let n = lens.len();
        // Without gaps the line is solid.
        if n == 0 {
            self.dash = None;
            return Ok(());
        }
        let period = 2.0 * lens.iter().sum::<f64>();
        let valid = period > 0.0 && period.is_finite() && phase.is_finite();
        if !valid || lens.iter().any(|v| *v < 0.0) {
            return refuse("line-style");
        }
        if n.is_multiple_of(2) && lens.iter().skip(1).step_by(2).all(|v| *v == 0.0) {
            self.dash = None;
            return Ok(());
        }
        // A negative phase counts back from the end of the pattern (ISO 32000-2 8.4.3.6).
        let mut left = phase.rem_euclid(period);
        let mut index = 0;
        // A dash of length 0 at the start is kept: it paints its caps.
        for len in lens.iter().chain(&lens) {
            if left < *len || left == 0.0 {
                break;
            }
            left -= len;
            index += 1;
        }
        let index = index % (2 * n);
        let len = lens.get(index % n).copied().unwrap_or(0.0);
        let held = mem.charge((lens.capacity() as u64).saturating_mul(8))?;
        self.dash = Some(Rc::new(Dash {
            lens,
            index,
            left: (len - left).max(0.0),
            _held: held,
        }));
        Ok(())
    }
}

/// The line segment that stands for a piece of a curve: the fill follows it.
#[derive(Clone, Copy)]
pub(super) struct Bend {
    /// The subpath, and the point of it where the segment ends.
    pub(super) end: (usize, usize),
    /// The control points of the piece, in device space.
    pub(super) c1: Point,
    pub(super) c2: Point,
}

impl Bend {
    /// The device space directions at the ends of the piece from `a` to `b`, if it turns evenly
    /// between them: both handles reach along the chord and not across it. A short handle may
    /// point anywhere, and turns the curve only where it is.
    fn even(&self, a: Point, b: Point) -> Option<(Point, Point)> {
        let from = [self.c1, self.c2, b].into_iter().find(|q| *q != a)?;
        let to = [self.c2, self.c1, a].into_iter().find(|q| *q != b)?;
        let chord = point(b.x - a.x, b.y - a.y);
        let from = point(from.x - a.x, from.y - a.y);
        let to = point(b.x - to.x, b.y - to.y);
        let along = |v: Point| {
            let (cross, dot) = turn(chord, v);
            let length = chord.x * chord.x + chord.y * chord.y;
            dot > 0.0 && cross.abs() <= dot && 4.0 * dot >= length
        };
        (along(from) && along(to)).then_some((from, to))
    }
}

fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn add(p: Point, v: Point) -> Point {
    point(p.x + v.x, p.y + v.y)
}

fn scaled(v: Point, by: f64) -> Point {
    point(v.x * by, v.y * by)
}

/// `v` turned a quarter to the left.
fn normal(v: Point) -> Point {
    point(-v.y, v.x)
}

fn rotated(v: Point, angle: f64) -> Point {
    let (sin, cos) = angle.sin_cos();
    point(v.x * cos - v.y * sin, v.x * sin + v.y * cos)
}

/// The sine and the cosine of the turn between two unit vectors.
fn turn(a: Point, b: Point) -> (f64, f64) {
    (a.x * b.y - a.y * b.x, a.x * b.x + a.y * b.y)
}

/// `v` through the linear part `m` of a matrix.
fn linear(m: &[f64; 4], v: Point) -> Point {
    let [a, b, c, d] = m;
    point(a * v.x + c * v.y, b * v.x + d * v.y)
}

/// The pen on the page.
struct Nib {
    /// User space to device space, without the translation, and back.
    to: [f64; 4],
    back: [f64; 4],
    /// Half the line width.
    half: f64,
    /// The angle between two points of an arc that keeps it within [`ARC_TOL`].
    step: f64,
}

impl Nib {
    fn new(half: f64, ctm: &Matrix) -> Flow<Nib> {
        let [a, b, c, d, ..] = ctm.0;
        let det = a * d - b * c;
        let back = [d / det, -b / det, -c / det, a / det];
        // The CTM flattens the page to a line, and has no inverse to find directions with.
        if back.iter().any(|v| !v.is_finite()) {
            return refuse("stroke");
        }
        // At least the largest radius of the ellipse.
        let radius = half * f64::hypot(a.hypot(b), c.hypot(d));
        let step = 2.0 * (1.0 - ARC_TOL / radius).max(0.0).acos();
        Ok(Nib {
            to: [a, b, c, d],
            back,
            half,
            step: step.min(FRAC_PI_2),
        })
    }

    /// The direction of the device vector `v` as a user space unit vector.
    fn direction(&self, v: Point) -> Flow<Point> {
        let u = linear(&self.back, v);
        let len = u.x.hypot(u.y);
        if len > 0.0 && len.is_finite() {
            Ok(point(u.x / len, u.y / len))
        } else {
            refuse("coordinate")
        }
    }

    /// The device space point half a line width from `p` along `v`.
    fn offset(&self, p: Point, v: Point) -> Point {
        add(p, linear(&self.to, scaled(v, self.half)))
    }
}

/// A part of a path whose direction turns evenly from its start to its end: not at all for a line
/// or for a leg of the control polygon of a curve, and as the curve does for a piece that turns
/// evenly. The sides of the stroke and its butt ends then follow the curve and not the chord,
/// which a wide line would show.
struct Segment {
    a: Point,
    b: Point,
    /// The user space direction at `a`.
    start: Point,
    turn: f64,
    /// In user space.
    len: f64,
}

impl Segment {
    fn at(&self, f: f64) -> Point {
        let (dx, dy) = (self.b.x - self.a.x, self.b.y - self.a.y);
        point(self.a.x + f * dx, self.a.y + f * dy)
    }

    fn direction(&self, f: f64) -> Point {
        rotated(self.start, self.turn * f)
    }
}

/// Calls `paint` with every piece of the stroke of `subs`, whose curves are `bends`, in order.
pub(super) fn stroke(
    subs: &[Subpath],
    bends: &[Bend],
    pen: &Pen,
    ctm: &Matrix,
    max_points: i64,
    mem: &Mem,
    paint: impl FnMut(&Subpath) -> Flow<()>,
) -> Flow<()> {
    let mut s = Stroker {
        pen,
        nib: Nib::new(pen.width / 2.0, ctm)?,
        max_points,
        piece: Subpath::default(),
        held: mem.charge(0)?,
        paint,
    };
    for (i, sub) in subs.iter().enumerate() {
        s.subpath(&sub.pts, sub.closed, |j| {
            let k = bends.binary_search_by_key(&(i, j), |b| b.end);
            k.ok().and_then(|k| bends.get(k).copied())
        })?;
    }
    Ok(())
}

struct Stroker<'a, F> {
    pen: &'a Pen,
    nib: Nib,
    /// The most points of one arc.
    max_points: i64,
    /// The outline of the current piece, and the charge for it.
    piece: Subpath,
    held: Held,
    paint: F,
}

impl<F: FnMut(&Subpath) -> Flow<()>> Stroker<'_, F> {
    fn subpath(
        &mut self,
        pts: &[Point],
        closed: bool,
        bend: impl Fn(usize) -> Option<Bend>,
    ) -> Flow<()> {
        // A lone `m` paints nothing (ISO 32000-1 8.5.3.2).
        let [first, _, ..] = pts else {
            return Ok(());
        };
        let pen = self.pen;
        // The pattern starts again with each subpath (ISO 32000-1 8.4.3.6).
        let (lens, mut index, mut left) = match pen.dash.as_deref() {
            None => (&[] as &[f64], 0, f64::INFINITY),
            Some(d) => (d.lens.as_slice(), d.index, d.left),
        };
        let n = lens.len().max(1);
        let mut a = *first;
        // The direction at the end of the segment before.
        let mut last = None;
        // The direction at the start of a closed subpath that starts in a dash. If it also ends in
        // one, the two are joined.
        let mut opening = None;

        let ends = pts.iter().skip(1).chain(closed.then_some(first));
        for (j, &end) in ends.enumerate() {
            // A piece of a curve that does not turn evenly is stroked along its control polygon,
            // which is as near to it as the chord is and has its directions.
            let piece = bend(j + 1);
            let even = piece.and_then(|k| k.even(a, end));
            let (c1, c2) = match (piece, even) {
                (Some(k), None) => (k.c1, k.c2),
                _ => (a, a),
            };
            // Whether a leg of this piece was drawn: the next one is not at a corner of the path.
            let mut inside = false;
            for b in [c1, c2, end] {
                let Some(s) = self.segment(a, b, even)? else {
                    continue;
                };
                let dash = index.is_multiple_of(2);
                match last {
                    Some(d) if dash && inside => self.swivel(a, d, s.start)?,
                    Some(d) if dash => self.join(a, d, s.start)?,
                    None if dash && closed => opening = Some(s.start),
                    None if dash => self.cap(a, scaled(s.start, -1.0))?,
                    // In a gap.
                    _ => {}
                }
                let slack = s.len * DASH_SLACK;
                let (mut pos, mut from): (f64, f64) = (0.0, 0.0);
                loop {
                    let dash = index.is_multiple_of(2);
                    let next = (index + 1) % (2 * n);
                    let next_len = lens.get(next % n).copied().unwrap_or(f64::INFINITY);
                    // A dash that ends on a corner has its cap before it, and one that starts
                    // there has it after. A dash of length 0 has both before it.
                    let stops = if dash || next_len == 0.0 {
                        left <= s.len - pos + slack
                    } else {
                        left < s.len - pos - slack
                    };
                    if !stops {
                        break;
                    }
                    pos += left;
                    let f = (pos / s.len).min(1.0);
                    if dash {
                        self.body(&s, from, f)?;
                        self.cap(s.at(f), s.direction(f))?;
                    } else {
                        self.cap(s.at(f), scaled(s.direction(f), -1.0))?;
                        from = f;
                    }
                    (index, left) = (next, next_len);
                }
                if index.is_multiple_of(2) {
                    self.body(&s, from, 1.0)?;
                }
                left = (left - (s.len - pos)).max(0.0);
                last = Some(s.direction(1.0));
                a = b;
                inside = true;
            }
        }

        let dash = index.is_multiple_of(2);
        match (last, opening) {
            // All points are the same. Round caps paint a dot, and the others nothing, for want of
            // a direction (ISO 32000-1 8.5.3.2).
            (None, _) if pen.cap == Cap::Round => self.dot(a),
            (None, _) => Ok(()),
            (Some(d), Some(o)) if dash => self.join(a, d, o),
            (Some(d), opening) => {
                if dash {
                    self.cap(a, d)?;
                }
                match opening {
                    Some(o) => self.cap(*first, scaled(o, -1.0)),
                    None => Ok(()),
                }
            }
        }
    }

    /// The segment from `a` to `b`, `None` if it is a point. `even` holds the directions at its
    /// ends, if it stands for a curve that turns evenly.
    fn segment(&self, a: Point, b: Point, even: Option<(Point, Point)>) -> Flow<Option<Segment>> {
        if a == b {
            return Ok(None);
        }
        let chord = point(b.x - a.x, b.y - a.y);
        let (from, to) = even.unwrap_or((chord, chord));
        let start = self.nib.direction(from)?;
        let (sin, cos) = turn(start, self.nib.direction(to)?);
        let u = linear(&self.nib.back, chord);
        Ok(Some(Segment {
            a,
            b,
            start,
            turn: sin.atan2(cos),
            len: u.x.hypot(u.y),
        }))
    }

    /// The part of `s` from `f0` to `f1`, without ends.
    fn body(&mut self, s: &Segment, f0: f64, f1: f64) -> Flow<()> {
        let n = self.steps(s.turn * (f1 - f0))?;
        let sides = |nib: &Nib, f: f64| {
            let (p, v) = (s.at(f), normal(s.direction(f)));
            (nib.offset(p, v), nib.offset(p, scaled(v, -1.0)))
        };
        let (mut l0, mut r0) = sides(&self.nib, f0);
        for i in 1..=n {
            let f = f0 + (f1 - f0) * i as f64 / n as f64;
            let (l1, r1) = sides(&self.nib, f);
            self.polygon([l0, l1, r1, r0])?;
            (l0, r0) = (l1, r1);
        }
        Ok(())
    }

    /// Turns the pen at `p`, inside a curve, from the direction `d0` to `d1`: both halves of its
    /// diameter sweep a sector.
    fn swivel(&mut self, p: Point, d0: Point, d1: Point) -> Flow<()> {
        let (sin, cos) = turn(d0, d1);
        // Straight on, or straight back, which leaves the diameter where it was.
        if self.nib.half == 0.0 || sin.abs() < PARALLEL {
            return Ok(());
        }
        let (v, angle) = (normal(d0), sin.atan2(cos));
        self.arc(p, v, angle)?;
        self.arc(p, scaled(v, -1.0), angle)
    }

    /// Fills the gap at `p`, where the direction changes from `d0` to `d1`.
    fn join(&mut self, p: Point, d0: Point, d1: Point) -> Flow<()> {
        let (sin, cos) = turn(d0, d1);
        let parallel = sin.abs() < PARALLEL;
        // Straight on, or a line without width: there is no gap.
        if self.nib.half == 0.0 || (parallel && cos > 0.0) {
            return Ok(());
        }
        // The gap is on the outside of the turn.
        let side = if sin > 0.0 { -1.0 } else { 1.0 };
        let (n0, n1) = (scaled(normal(d0), side), scaled(normal(d1), side));
        if self.pen.join == Join::Round {
            return self.arc(p, n0, -side * sin.abs().atan2(cos));
        }
        let (o0, o1) = (self.nib.offset(p, n0), self.nib.offset(p, n1));
        // The miter is 1 / cos(turn / 2) line widths long.
        let limit = self.pen.miter_limit;
        if self.pen.join == Join::Miter && limit * limit * (1.0 + cos) >= 2.0 {
            let tip = scaled(add(n0, n1), 1.0 / (1.0 + cos));
            return self.polygon([p, o0, self.nib.offset(p, tip), o1]);
        }
        // Straight back: a bevel has no area.
        if parallel {
            return Ok(());
        }
        self.polygon([p, o0, o1])
    }

    /// The cap of a line that ends at `p` and runs in the direction `d` there.
    fn cap(&mut self, p: Point, d: Point) -> Flow<()> {
        // A line without width has caps without size.
        if self.nib.half == 0.0 {
            return Ok(());
        }
        let v = normal(d);
        match self.pen.cap {
            Cap::Butt => Ok(()),
            Cap::Round => self.arc(p, v, -PI),
            Cap::Square => {
                let w = scaled(v, -1.0);
                let corners = [v, add(v, d), add(w, d), w];
                self.polygon(corners.map(|v| self.nib.offset(p, v)))
            }
        }
    }

    /// The round dot of a subpath without length.
    fn dot(&mut self, p: Point) -> Flow<()> {
        // For the pixel of a dot without width.
        self.polygon([p, p])?;
        self.cap(p, point(1.0, 0.0))?;
        self.cap(p, point(-1.0, 0.0))
    }

    /// The sector of the pen at `p` from the direction `from` through `angle`.
    fn arc(&mut self, p: Point, from: Point, angle: f64) -> Flow<()> {
        let n = self.steps(angle)?;
        let points = n.unsigned_abs().saturating_add(2);
        // Twice the points, for the copy when the buffer grows.
        let need = points.saturating_mul(2 * size_of::<Point>() as u64);
        let more = need.saturating_sub(self.held.bytes());
        self.held.grow_by(more)?;
        let pts = &mut self.piece.pts;
        pts.clear();
        pts.try_reserve_exact(usize::try_from(points).unwrap_or(usize::MAX))?;
        pts.push(p);
        for i in 0..=n {
            let v = rotated(from, angle * i as f64 / n as f64);
            pts.push(self.nib.offset(p, v));
        }
        self.emit()
    }

    /// The straight steps an arc of `angle` takes.
    fn steps(&self, angle: f64) -> Flow<i64> {
        let n = (angle.abs() / self.nib.step).ceil().max(1.0) as i64;
        check("path-points", n, self.max_points)?;
        Ok(n)
    }

    fn polygon<const N: usize>(&mut self, pts: [Point; N]) -> Flow<()> {
        self.piece.pts.clear();
        self.piece.pts.extend_from_slice(&pts);
        self.emit()
    }

    fn emit(&mut self) -> Flow<()> {
        // Also false for NaN.
        let fits = |p: &Point| p.x.abs() <= MAX_COORDINATE && p.y.abs() <= MAX_COORDINATE;
        if !self.piece.pts.iter().all(fits) {
            return refuse("coordinate");
        }
        (self.paint)(&self.piece)
    }
}
