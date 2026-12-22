//! Shadings (ISO 32000-1 8.7.4.5): functions, axial and radial ones, and the meshes of triangles
//! and of patches.
//!
//! Adapted from the shadings of hayro-interpret 0.10.0 (Apache-2.0 OR MIT, see NOTICE): how the
//! data of a mesh is read, the order of the points of a patch, the inner points of a Coons patch,
//! and which circle of a radial shading a point is on. Changed: it reads through the strict getters
//! and the budgets of the page, refuses what is damaged, paints every pixel that the shading
//! touches, and cuts a patch into pieces of a few pixels, whatever its size.
//!
//! A pixel has the colour at its centre, or at the point of the shading that is near it when the
//! centre is outside. `/AntiAlias` is a hint, and nothing here is smoothed.
// ponytail: functions are run for each pixel. A table of the colours of a function of one input
// would be faster, and off by a step where the function jumps.

use super::function::{Function, MAX_VALUES};
use super::image::is_space;
use super::pattern::{Picture, around, overlap, pixels_around};
use super::*;
use crate::image::Rect;
use crate::render::page::Subpath;
use pdf::Bytes;

const WHAT: &str = "shading";

/// Half a pixel, less what [`snap`] evens out: a pixel does not touch an edge on its boundary.
const HALF: f64 = 0.5 - 1.0 / 65536.0;

/// The longest side of the pieces that a patch is cut into, in pixels. Their sides are also
/// within [`CURVE_TOL`] of straight.
const PIECE: f64 = 4.0;

/// The halvings of a patch. Each side takes some 40 from the largest coordinate to a piece.
const PATCH_DEPTH: u32 = 100;

/// Where in the stream the points of a patch are: by column, along u, and then by row, along v.
const NET: [[usize; 4]; 4] = [[0, 1, 2, 3], [11, 12, 13, 4], [10, 15, 14, 5], [9, 8, 7, 6]];

/// The components of a colour, or the input of the functions.
type Values = [f64; MAX_VALUES];

/// The control points of a patch, as in [`NET`].
type Net = [[Point; 4]; 4];

pub(super) struct Shading {
    space: Space,
    /// One for all components of the colour, or one for each; none for a mesh that has them.
    functions: Vec<Function>,
    /// The colour where the shading is not.
    background: Option<[u8; 3]>,
    bbox: Option<Quad>,
    geometry: Geometry,
    _held: Held,
}

enum Geometry {
    /// Type 1, in the domain of its function.
    Function(Quad),
    Axial(Axial),
    Radial(Radial),
    Mesh(Mesh),
}

/// A box of some space on the page.
struct Quad {
    from_page: Matrix,
    /// Left, bottom, right and top in its space.
    own: [f64; 4],
    /// Those of the box around it on the page.
    page: [f64; 4],
}

impl Quad {
    fn new([x0, y0, x1, y1]: [f64; 4], to_page: &Matrix) -> Flow<Quad> {
        let own = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        if x0 == x1 || y0 == y1 {
            return refuse(WHAT);
        }
        let (most, least) = (f64::INFINITY, f64::NEG_INFINITY);
        let mut page = [most, most, least, least];
        for (x, y) in [(x0, y0), (x1, y0), (x1, y1), (x0, y1)] {
            let p = device(to_page, x, y)?;
            let [l, t, r, b] = page;
            page = [l.min(p.x), t.min(p.y), r.max(p.x), b.max(p.y)];
        }
        Ok(Quad {
            from_page: inverse(to_page)?,
            own,
            page,
        })
    }

    /// The point of the box nearest to the centre `(x, y)` of a pixel, `None` when the pixel does
    /// not touch the box.
    fn at(&self, (x, y): (f64, f64)) -> Option<[f64; 2]> {
        // Two parallelograms are apart when they are so across a side of one of them.
        let apart = |v: f64, reach: f64, lo: f64, hi: f64| v + reach <= lo || v - reach >= hi;
        let [left, top, right, bottom] = self.page;
        if apart(x, HALF, left, right) || apart(y, HALF, top, bottom) {
            return None;
        }
        let m = &self.from_page.0;
        let (x, y) = self.from_page.apply(x, y);
        let [left, bottom, right, top] = self.own;
        let (rx, ry) = (m[0].abs() + m[2].abs(), m[1].abs() + m[3].abs());
        if apart(x, rx * HALF, left, right) || apart(y, ry * HALF, bottom, top) {
            return None;
        }
        Some([x.clamp(left, right), y.clamp(bottom, top)])
    }
}

/// What axial and radial shadings share: `/Domain` and `/Extend`.
struct Range {
    domain: [f64; 2],
    extend: [bool; 2],
}

impl Range {
    /// The input of the functions at the part `s` of the way.
    fn input(&self, s: f64) -> [f64; 2] {
        let [from, to] = self.domain;
        [from + s.clamp(0.0, 1.0) * (to - from), 0.0]
    }
}

struct Axial {
    /// The part of the way along the axis is `x * way[0] + y * way[1] + way[2]` on the page.
    way: [f64; 3],
    range: Range,
}

impl Axial {
    fn at(&self, (x, y): (f64, f64)) -> Option<[f64; 2]> {
        let [a, b, c] = self.way;
        let s = x * a + y * b + c;
        let reach = (a.abs() + b.abs()) * HALF;
        let [before, after] = self.range.extend;
        let shown = (before || s + reach > 0.0) && (after || s - reach < 1.0);
        shown.then(|| self.range.input(s))
    }
}

struct Radial {
    from_page: Matrix,
    /// The centre and the radius of the first circle, and how far those of the second are.
    first: [f64; 3],
    change: [f64; 3],
    range: Range,
}

impl Radial {
    fn at(&self, (x, y): (f64, f64)) -> Flow<Option<[f64; 2]>> {
        // The centre of the pixel, or else a corner of it.
        let centre = self.from_page.apply(x, y);
        let corners = [(-1, -1), (1, -1), (-1, 1), (1, 1)].map(|(dx, dy)| {
            let (dx, dy) = (f64::from(dx) * HALF, f64::from(dy) * HALF);
            self.from_page.apply(x + dx, y + dy)
        });
        for (x, y) in std::iter::once(centre).chain(corners) {
            if let Some(s) = self.circle(x, y)? {
                return Ok(Some(self.range.input(s)));
            }
        }
        // Or else where the axis through the two centres crosses a side of the pixel. A cone can
        // be thinner than a pixel. Its width changes evenly along the axis, so one that crosses
        // the pixel has one of these points or a corner.
        let ([x0, y0, _], [dx, dy, _]) = (self.first, self.change);
        let off = |(x, y): (f64, f64)| dx * (y - y0) - dy * (x - x0);
        for (i, j) in [(0, 1), (1, 3), (3, 2), (2, 0)] {
            let (a, b) = (corners[i], corners[j]);
            let (from, to) = (off(a), off(b));
            if from * to < 0.0 {
                let t = from / (from - to);
                if let Some(s) = self.circle(a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1))? {
                    return Ok(Some(self.range.input(s)));
                }
            }
        }
        Ok(None)
    }

    /// Which circle is seen at a point of user space: of those through it the last one.
    fn circle(&self, x: f64, y: f64) -> Flow<Option<f64>> {
        let ([x0, y0, r0], [dx, dy, dr]) = (self.first, self.change);
        let (x, y) = (x - x0, y - y0);
        // The circle s goes through the point when a s^2 - 2 b s + c is 0.
        let a = dx * dx + dy * dy - dr * dr;
        let b = x * dx + y * dy + r0 * dr;
        let c = x * x + y * y - r0 * r0;
        let square = b * b - a * c;
        if !square.is_finite() {
            return refuse("coordinate");
        }
        let found = if a.abs() <= 1e-9 * (dx * dx + dy * dy + dr * dr) {
            // The circles touch in one point, and only one goes through any other.
            [c / (2.0 * b), f64::NAN]
        } else if square < 0.0 {
            return Ok(None);
        } else {
            let (s, t) = ((b + square.sqrt()) / a, (b - square.sqrt()) / a);
            [s.max(t), s.min(t)]
        };
        let [before, after] = self.range.extend;
        let seen = |s: &f64| {
            s.is_finite() && r0 + s * dr >= 0.0 && (before || *s >= 0.0) && (after || *s <= 1.0)
        };
        Ok(found.into_iter().find(seen))
    }
}

/// A shading of type 4 to 7, in the space of its stream.
struct Mesh {
    kind: i64,
    to_page: Matrix,
    data: Bytes,
    /// The bits of a coordinate, of a value and of an edge flag.
    bits: [usize; 3],
    /// The least and the greatest x, y and value, two and two.
    decode: Vec<f64>,
    /// The values of a vertex.
    values: usize,
    /// The vertices in a row of a lattice.
    columns: usize,
    /// The fewest bytes of a vertex or a patch.
    least: usize,
}

impl Mesh {
    /// Calls `f` with each triangle, as 3 points on the page and their values, or with each patch,
    /// as 16 points in the order of a type 7 stream and the values of its 4 corners.
    fn each(
        &self,
        meter: &mut Meter<'_>,
        mem: &Mem,
        mut f: impl FnMut(&mut Meter<'_>, &[Point], &[Values]) -> Flow<()>,
    ) -> Flow<()> {
        let mut reader = Reader { mesh: self, at: 0 };
        if self.kind == 5 {
            return self.lattice(reader, meter, mem, f);
        }
        let mut points = [Point::default(); 16];
        let mut values = [[0.0; MAX_VALUES]; 4];
        let mut first = true;
        while reader.more()? {
            meter.charge(PIECE_WORK)?;
            let flag = reader.flag()?;
            // Nothing is before the first one, and a triangle has no side 3 to go on from.
            if (first && flag != 0) || (flag == 3 && self.kind == 4) {
                return refuse(WHAT);
            }
            first = false;
            if self.kind == 4 {
                if flag == 0 {
                    for i in 0..2 {
                        (points[i], values[i]) = reader.vertex()?;
                        // That of the next two has no meaning.
                        reader.flag()?;
                    }
                } else {
                    // Side 1 is from the second to the third vertex, and side 2 from the first.
                    let from = flag % 2;
                    (points[0], values[0]) = (points[from], values[from]);
                    (points[1], values[1]) = (points[2], values[2]);
                }
                (points[2], values[2]) = reader.vertex()?;
                f(meter, &points[..3], &values[..3])?;
                continue;
            }

            let (mut known, mut colors) = (0, 0);
            if flag != 0 {
                // The first side is one of the patch before.
                let (old, old_values) = (points, values);
                for i in 0..4 {
                    points[i] = old[(3 * flag + i) % 12];
                }
                values[0] = old_values[flag];
                values[1] = old_values[(flag + 1) % 4];
                (known, colors) = (4, 2);
            }
            let count = if self.kind == 6 { 12 } else { 16 };
            for p in &mut points[known..count] {
                *p = reader.point()?;
            }
            for v in &mut values[colors..] {
                *v = reader.values()?;
            }
            if self.kind == 6 {
                add_inner(&mut points);
            }
            f(meter, &points, &values)?;
        }
        // As a lattice without a row, a mesh without a vertex or a patch is damaged.
        if first {
            return refuse(WHAT);
        }
        Ok(())
    }

    /// As [`Mesh::each`], for type 5: every four neighbours are two triangles.
    fn lattice(
        &self,
        mut reader: Reader<'_>,
        meter: &mut Meter<'_>,
        mem: &Mem,
        mut f: impl FnMut(&mut Meter<'_>, &[Point], &[Values]) -> Flow<()>,
    ) -> Flow<()> {
        // A vertex takes a byte at least.
        if self.columns > self.data.len() {
            return refuse(WHAT);
        }
        // The last vertex of each column.
        let mut row: Vec<(Point, Values)> = Vec::new();
        let _held = mem.charge((self.columns * size_of::<(Point, Values)>()) as u64)?;
        row.try_reserve_exact(self.columns)?;
        let mut corner = (Point::default(), [0.0; MAX_VALUES]);
        let mut count = 0;
        while reader.more()? {
            meter.charge(PIECE_WORK)?;
            let new = reader.vertex()?;
            let column = count % self.columns;
            count += 1;
            if row.len() < self.columns {
                row.push(new);
                continue;
            }
            let above = std::mem::replace(&mut row[column], new);
            if column > 0 {
                let left = row[column - 1];
                let points = [corner.0, above.0, left.0, new.0];
                let values = [corner.1, above.1, left.1, new.1];
                f(meter, &points[..3], &values[..3])?;
                f(meter, &points[1..], &values[1..])?;
            }
            corner = above;
        }
        // Half a row, or one that has no other to go with.
        if !count.is_multiple_of(self.columns) || count == self.columns {
            return refuse(WHAT);
        }
        Ok(())
    }
}

/// Works out the inner points of a Coons patch (ISO 32000-1 8.7.4.5.8).
fn add_inner(points: &mut [Point; 16]) {
    for (i, j) in [(1, 1), (1, 2), (2, 1), (2, 2)] {
        // The corner beside it is a, b and the one opposite c, d.
        let (a, b) = (3 * (i - 1), 3 * (j - 1));
        let (c, d) = (3 - a, 3 - b);
        let p = |i: usize, j: usize| points[NET[i][j]];
        let sum = |of: fn(Point) -> f64| {
            let v = |i: usize, j: usize| of(p(i, j));
            let near = 6.0 * (v(a, j) + v(i, b)) - 4.0 * v(a, b);
            let far = 3.0 * (v(c, j) + v(i, d)) - 2.0 * (v(a, d) + v(c, b)) - v(c, d);
            (near + far) / 9.0
        };
        let inner = Point {
            x: sum(|p| p.x),
            y: sum(|p| p.y),
        };
        points[NET[i][j]] = inner;
    }
}

/// Reads the data of a mesh.
struct Reader<'m> {
    mesh: &'m Mesh,
    /// The bits read.
    at: usize,
}

impl Reader<'_> {
    /// Whether another vertex or patch follows. Each starts on a byte.
    fn more(&mut self) -> Flow<bool> {
        self.at = self.at.next_multiple_of(8);
        let rest = self.mesh.data.get(self.at / 8..).unwrap_or(&[]);
        if rest.len() >= self.mesh.least {
            return Ok(true);
        }
        // Writers add line ends.
        if rest.iter().all(is_space) {
            Ok(false)
        } else {
            refuse(WHAT)
        }
    }

    /// The next `bits`, at most 32.
    fn take(&mut self, bits: usize) -> Flow<u64> {
        let end = self.at + bits;
        let Some(bytes) = self.mesh.data.get(self.at / 8..end.div_ceil(8)) else {
            return refuse(WHAT);
        };
        self.at = end;
        let v = bytes.iter().fold(0u64, |v, b| (v << 8) | u64::from(*b));
        Ok((v >> (end.next_multiple_of(8) - end)) & ((1u64 << bits) - 1))
    }

    /// The edge flag that a vertex or a patch starts with. Only its lowest two bits count.
    fn flag(&mut self) -> Flow<usize> {
        self.at = self.at.next_multiple_of(8);
        Ok((self.take(self.mesh.bits[2])? & 3) as usize)
    }

    /// The number that goes with the pair `i` of `/Decode`.
    fn number(&mut self, i: usize) -> Flow<f64> {
        let bits = self.mesh.bits[usize::from(i > 1)];
        let v = self.take(bits)? as f64;
        let [lo, hi] = self.mesh.decode.as_chunks::<2>().0[i];
        Ok(lo + v * (hi - lo) / ((1u64 << bits) - 1) as f64)
    }

    fn point(&mut self) -> Flow<Point> {
        let (x, y) = (self.number(0)?, self.number(1)?);
        device(&self.mesh.to_page, x, y)
    }

    fn values(&mut self) -> Flow<Values> {
        let mut values = [0.0; MAX_VALUES];
        for i in 0..self.mesh.values {
            values[i] = self.number(2 + i)?;
        }
        Ok(values)
    }

    fn vertex(&mut self) -> Flow<(Point, Values)> {
        Ok((self.point()?, self.values()?))
    }
}

/// Paints the triangles and the patches of a mesh.
struct Painter<'r> {
    shading: &'r Shading,
    bounds: Rect,
    clip: &'r Clip,
    canvas: Canvas,
    mem: &'r Mem,
}

impl Painter<'_> {
    fn triangle(
        &mut self,
        corners: [Point; 3],
        values: &[Values],
        meter: &mut Meter<'_>,
    ) -> Flow<()> {
        let [a, b, c] = corners;
        // Not visible: it has no area.
        if cross(a, b, c) == 0.0 {
            return Ok(());
        }
        meter.charge(PIECE_WORK)?;
        let shape = [Subpath {
            pts: corners.to_vec(),
            closed: true,
        }];
        let (shading, clip, mem) = (self.shading, self.clip, self.mem);
        let canvas = &mut self.canvas;
        scan(&shape, false, clip, meter, mem, |meter, y, x0, x1| {
            let Some(row) = canvas.row(y, x0, x1, None) else {
                return Ok(());
            };
            for (x, pixel) in (x0..x1).zip(row.pixels) {
                let centre = Point {
                    x: x as f64 + 0.5,
                    y: y as f64 + 0.5,
                };
                let mut mixed = [0.0; MAX_VALUES];
                for (values, part) in values.iter().zip(parts(centre, corners)) {
                    for (mixed, v) in mixed.iter_mut().zip(values) {
                        *mixed += part * v;
                    }
                }
                let [r, g, b] = shading.color(&mixed, meter)?;
                *pixel = [r, g, b, u8::MAX];
            }
            Ok(())
        })
    }

    /// Paints the part of a patch from `u[0]` to `u[1]` and from `v[0]` to `v[1]`, of which `net`
    /// are the control points. `values` are those of the corners of the whole patch.
    fn patch(
        &mut self,
        net: &Net,
        values: &[Values],
        (u, v): ([f64; 2], [f64; 2]),
        depth: u32,
        meter: &mut Meter<'_>,
    ) -> Flow<()> {
        meter.charge(PIECE_WORK)?;
        // Not visible: the patch is inside the hull of its points.
        if overlap(&pixels_around(net.as_flattened()), &self.bounds).is_empty() {
            return Ok(());
        }
        let ([u0, u1], [v0, v1]) = (u, v);
        let turned = turn(net);
        let (cut_v, cut_u) = (coarse(net), coarse(&turned));
        if cut_v || cut_u {
            let Some(depth) = depth.checked_sub(1) else {
                return refuse("coordinate");
            };
            // Where a patch folds over itself, the greatest v is on top, and of one v the greatest
            // u. So the rows are painted one after the other.
            if cut_v {
                let mid = (v0 + v1) / 2.0;
                let halves = net.map(halves);
                let (low, high) = (halves.map(|h| h[0]), halves.map(|h| h[1]));
                self.patch(&low, values, (u, [v0, mid]), depth, meter)?;
                return self.patch(&high, values, (u, [mid, v1]), depth, meter);
            }
            let mid = (u0 + u1) / 2.0;
            let halves = turned.map(halves);
            let (low, high) = (halves.map(|h| h[0]), halves.map(|h| h[1]));
            self.patch(&turn(&low), values, ([u0, mid], v), depth, meter)?;
            return self.patch(&turn(&high), values, ([mid, u1], v), depth, meter);
        }

        let at = |u: f64, v: f64| -> Values {
            std::array::from_fn(|i| {
                let left = (1.0 - v) * values[0][i] + v * values[1][i];
                let right = (1.0 - v) * values[3][i] + v * values[2][i];
                (1.0 - u) * left + u * right
            })
        };
        let corners = [net[0][0], net[3][0], net[0][3], net[3][3]];
        let values = [at(u0, v0), at(u1, v0), at(u0, v1), at(u1, v1)];
        let [a, b, c, d] = corners;
        self.triangle([a, b, c], &values[..3], meter)?;
        self.triangle([b, c, d], &values[1..], meter)
    }
}

/// The net with its columns as rows.
fn turn(net: &Net) -> Net {
    std::array::from_fn(|i| net.map(|curve| curve[i]))
}

/// The greatest length of the four control polygons, which no curve is longer than.
fn longest(net: &Net) -> f64 {
    let side = |a: Point, b: Point| f64::hypot(b.x - a.x, b.y - a.y);
    let length = |c: &[Point; 4]| side(c[0], c[1]) + side(c[1], c[2]) + side(c[2], c[3]);
    net.iter().map(length).fold(0.0, f64::max)
}

/// Whether a curve of the net is too long or too bent to be taken for its chord.
fn coarse(net: &Net) -> bool {
    let bent = |c: &[Point; 4]| {
        let off = |p: Point| off_segment(p, c[0], c[3]);
        off(c[1]) > CURVE_TOL || off(c[2]) > CURVE_TOL
    };
    longest(net) > PIECE || net.iter().any(bent)
}

/// Twice the area of the triangle, below 0 when it turns the other way.
fn cross(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

/// How much of each corner is in the point of the triangle nearest to `p`. It has an area.
fn parts(p: Point, [a, b, c]: [Point; 3]) -> [f64; 3] {
    let sides = [(b, c), (c, a), (a, b)];
    let inside = sides.map(|(from, to)| cross(from, to, p) / cross(a, b, c));
    if inside.iter().all(|v| *v >= 0.0) {
        return inside;
    }
    let mut nearest = (f64::INFINITY, [1.0, 0.0, 0.0]);
    for (i, (from, to)) in sides.into_iter().enumerate() {
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        let along = (p.x - from.x) * dx + (p.y - from.y) * dy;
        let t = (along / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let distance = f64::hypot(from.x + t * dx - p.x, from.y + t * dy - p.y);
        if distance < nearest.0 {
            let mut parts = [0.0; 3];
            parts[(i + 1) % 3] = 1.0 - t;
            parts[(i + 2) % 3] = t;
            nearest = (distance, parts);
        }
    }
    nearest.1
}

impl Shading {
    /// Whether overprint keeps something below a paint with it.
    pub(super) fn overprints(&self) -> bool {
        self.space.overprints()
    }

    /// The colour of a pixel, `None` where nothing is painted. `drawn` is the pixel in the picture
    /// of a mesh.
    pub(super) fn at(
        &self,
        x: i64,
        y: i64,
        drawn: [u8; 4],
        meter: &mut Meter<'_>,
    ) -> Flow<Option<[u8; 3]>> {
        let centre = (x as f64 + 0.5, y as f64 + 0.5);
        if self.bbox.as_ref().is_some_and(|b| b.at(centre).is_none()) {
            return Ok(self.background);
        }
        let input = match &self.geometry {
            Geometry::Function(domain) => domain.at(centre),
            Geometry::Axial(s) => s.at(centre),
            Geometry::Radial(s) => s.at(centre)?,
            Geometry::Mesh(_) => {
                let [r, g, b, alpha] = drawn;
                let color = (alpha != 0).then_some([r, g, b]);
                return Ok(color.or(self.background));
            }
        };
        match input {
            Some(input) => self.color(&input, meter).map(Some),
            None => Ok(self.background),
        }
    }

    /// The colour of `values`: the input of the functions, or the components when there are none.
    fn color(&self, values: &[f64], meter: &mut Meter<'_>) -> Flow<[u8; 3]> {
        let mut out = [0.0; MAX_VALUES];
        let out = &mut out[..self.space.components()];
        match self.functions.as_slice() {
            [] => {
                for (out, v) in out.iter_mut().zip(values) {
                    *out = *v;
                }
            }
            [one] => one.eval(values, out, meter)?,
            each => {
                for (out, f) in out.iter_mut().zip(each) {
                    f.eval(values, std::slice::from_mut(out), meter)?;
                }
            }
        }
        self.space.color(out, meter)
    }
}

impl Raster<'_> {
    /// The shading that `raw` is or refers to. `ctm` is from its space to the page, and
    /// `background` tells whether its `/Background` counts.
    pub(super) fn shading(
        &mut self,
        raw: &Object,
        ctm: &Matrix,
        background: bool,
    ) -> Flow<Shading> {
        let (mut o, _copy) = self.resolve(raw)?;
        let dict = match &o {
            Object::Dict(d) => d,
            Object::Stream(sd) => &sd.dict,
            _ => return refuse(WHAT),
        };
        let kind = self.d.strict_int(dict, b"ShadingType")?;
        let Some(space) = dict.find(b"ColorSpace") else {
            return refuse(WHAT);
        };
        let space = self.space(space)?;
        // What is between two indices is not between their colours.
        if matches!(space, Space::Indexed(_)) {
            return refuse("color-space");
        }
        let n = space.components();
        let mut held = self.mem.hold();
        let inputs = if kind == Some(1) { 2 } else { 1 };
        let functions = self.shading_functions(dict, inputs, n, &mut held)?;
        let mut color = None;
        if background && let Some(v) = self.list(dict, b"Background", &mut held)? {
            if v.len() != n {
                return refuse(WHAT);
            }
            color = Some(space.color(&v, &mut self.meter)?);
        }
        let mut bbox = None;
        if let Some(b) = self.entry_numbers::<4>(dict, b"BBox", WHAT)? {
            bbox = Some(Quad::new(b, ctm)?);
        }
        let geometry = match kind {
            Some(1..=3) if functions.is_empty() => return refuse(WHAT),
            Some(1) => {
                let domain = self.entry_numbers::<4>(dict, b"Domain", WHAT)?;
                let [x0, x1, y0, y1] = domain.unwrap_or([0.0, 1.0, 0.0, 1.0]);
                let matrix = self.entry_numbers::<6>(dict, b"Matrix", WHAT)?;
                let to_page = finite(matrix.map_or(IDENTITY, Matrix).mul(ctm))?;
                Geometry::Function(Quad::new([x0, y0, x1, y1], &to_page)?)
            }
            Some(2) => Geometry::Axial(self.axial(dict, ctm)?),
            Some(3) => Geometry::Radial(self.radial(dict, ctm)?),
            Some(kind @ 4..=7) => {
                let values = if functions.is_empty() { n } else { 1 };
                let mut mesh = self.mesh_format(dict, kind, values, ctm, &mut held)?;
                let Object::Stream(sd) = &mut o else {
                    return refuse(WHAT);
                };
                mesh.data = match self.data(sd, self.lim.stream_bytes(), WHAT)? {
                    (data, None) => data,
                    _ => return refuse(WHAT),
                };
                Geometry::Mesh(mesh)
            }
            _ => return refuse(WHAT),
        };
        Ok(Shading {
            space,
            functions,
            background: color,
            bbox,
            geometry,
            _held: held,
        })
    }

    /// `/Function` of a shading in a space of `n` components: a function of `inputs` for all of
    /// them, or one for each.
    fn shading_functions(
        &mut self,
        dict: &Dict,
        inputs: usize,
        n: usize,
        held: &mut Held,
    ) -> Flow<Vec<Function>> {
        let Some(raw) = dict.find(b"Function").filter(|o| !o.is_null()) else {
            return Ok(Vec::new());
        };
        let (o, _copy) = self.resolve(raw)?;
        let each = match &o {
            Object::Array(a) => a.as_slice(),
            _ => std::slice::from_ref(raw),
        };
        if each.len() != 1 && each.len() != n {
            return refuse("function");
        }
        let outputs = if each.len() == 1 { n } else { 1 };
        let mut functions = Vec::new();
        held.grow_by((each.len() * size_of::<Function>()) as u64)?;
        functions.try_reserve_exact(each.len())?;
        for raw in each {
            let function = self.function(raw)?;
            if (function.inputs(), function.outputs()) != (inputs, outputs) {
                return refuse("function");
            }
            functions.push(function);
        }
        Ok(functions)
    }

    fn range(&mut self, dict: &Dict) -> Flow<Range> {
        let domain = self.entry_numbers::<2>(dict, b"Domain", WHAT)?;
        let mut extend = [false; 2];
        if let Some((entry, _held)) = self.entry(dict, b"Extend")? {
            let Object::Array(entry) = entry else {
                return refuse(WHAT);
            };
            if entry.len() != 2 {
                return refuse(WHAT);
            }
            for (extend, o) in extend.iter_mut().zip(&entry) {
                let (Object::Bool(v), _held) = self.resolve(o)? else {
                    return refuse(WHAT);
                };
                *extend = v;
            }
        }
        Ok(Range {
            domain: domain.unwrap_or([0.0, 1.0]),
            extend,
        })
    }

    fn axial(&mut self, dict: &Dict, ctm: &Matrix) -> Flow<Axial> {
        let Some([x0, y0, x1, y1]) = self.entry_numbers::<4>(dict, b"Coords", WHAT)? else {
            return refuse(WHAT);
        };
        let m = inverse(ctm)?.0;
        let (dx, dy) = (x1 - x0, y1 - y0);
        let square = dx * dx + dy * dy;
        let (kx, ky) = (dx / square, dy / square);
        let way = [
            kx * m[0] + ky * m[1],
            kx * m[2] + ky * m[3],
            kx * (m[4] - x0) + ky * (m[5] - y0),
        ];
        // Not finite either when both ends are one point, and viewers do not agree on what to
        // paint then.
        if !way.iter().all(|v| v.is_finite()) {
            return refuse(WHAT);
        }
        Ok(Axial {
            way,
            range: self.range(dict)?,
        })
    }

    fn radial(&mut self, dict: &Dict, ctm: &Matrix) -> Flow<Radial> {
        let Some([x0, y0, r0, x1, y1, r1]) = self.entry_numbers::<6>(dict, b"Coords", WHAT)? else {
            return refuse(WHAT);
        };
        let range = self.range(dict)?;
        let from_page = inverse(ctm)?;
        let change = [x1 - x0, y1 - y0, r1 - r0];
        if r0 < 0.0 || r1 < 0.0 || change == [0.0; 3] {
            return refuse(WHAT);
        }
        // How thin the shading is. It has no end where the circles grow and are extended.
        let mut thin = 2.0 * r0.max(r1);
        match range.extend {
            [_, true] if r1 > r0 => thin = f64::INFINITY,
            [true, _] if r0 > r1 => thin = f64::INFINITY,
            // A ring, or the band that the circles leave on their way. A ring, which is one circle
            // inside the other with a hole, is as narrow as where the two are nearest.
            [false, false] => {
                let (apart, grown) = (f64::hypot(change[0], change[1]), change[2].abs());
                let ring = apart <= grown && r0.min(r1) > 0.0;
                thin = thin.min(if ring { grown - apart } else { grown + apart });
            }
            _ => {}
        }
        // Under two pixels it can lie between the points that are looked at.
        let m = &from_page.0;
        let pixel = (m[0].abs() + m[2].abs()).max(m[1].abs() + m[3].abs());
        if thin < 2.0 * pixel {
            return refuse(WHAT);
        }
        Ok(Radial {
            from_page,
            first: [x0, y0, r0],
            change,
            range,
        })
    }

    /// The mesh of type `kind` that the stream dictionary `dict` tells of, without its data.
    fn mesh_format(
        &mut self,
        dict: &Dict,
        kind: i64,
        values: usize,
        ctm: &Matrix,
        held: &mut Held,
    ) -> Flow<Mesh> {
        let mut number = |key: &[u8], valid: &[i64]| -> Flow<usize> {
            match self.d.strict_int(dict, key)? {
                Some(v) if valid.contains(&v) => Ok(v as usize),
                _ => refuse(WHAT),
            }
        };
        let coordinate = number(b"BitsPerCoordinate", &[1, 2, 4, 8, 12, 16, 24, 32])?;
        let component = number(b"BitsPerComponent", &[1, 2, 4, 8, 12, 16])?;
        // A lattice has rows in place of flags.
        let (mut flag, mut columns) = (0, 0);
        if kind == 5 {
            let row = self.d.strict_int(dict, b"VerticesPerRow")?;
            let row = row.and_then(|v| usize::try_from(v).ok());
            let Some(row @ 2..) = row else {
                return refuse(WHAT);
            };
            columns = row;
        } else {
            flag = number(b"BitsPerFlag", &[2, 4, 8])?;
        }
        let Some(decode) = self.list(dict, b"Decode", held)? else {
            return refuse(WHAT);
        };
        if decode.len() != 4 + 2 * values {
            return refuse(WHAT);
        }

        let size = |points: usize, corners: usize| {
            flag + 2 * points * coordinate + corners * values * component
        };
        let (whole, least) = match kind {
            6 => (size(12, 4), size(8, 2)),
            7 => (size(16, 4), size(12, 2)),
            _ => (0, size(1, 1).next_multiple_of(8)),
        };
        // Readers do not agree on what follows a patch that ends within a byte.
        if !whole.is_multiple_of(8) || !least.is_multiple_of(8) {
            return refuse(WHAT);
        }
        Ok(Mesh {
            kind,
            to_page: *ctm,
            data: Bytes::new(Vec::new(), 0, None),
            bits: [coordinate, component, flag],
            decode,
            values,
            columns,
            least: least / 8,
        })
    }

    /// Draws what `shading` shows on the pixels `area`, if it is a mesh and shows something.
    pub(super) fn mesh(&mut self, shading: &Shading, area: Rect) -> Flow<Option<Picture>> {
        let Geometry::Mesh(mesh) = &shading.geometry else {
            return Ok(None);
        };
        let mut bounds = None;
        mesh.each(&mut self.meter, &self.mem, |_, points, _| {
            bounds = Some(around(bounds, pixels_around(points)));
            Ok(())
        })?;
        let bounds = bounds.map(|b| overlap(&b, &area));
        let Some(bounds) = bounds.filter(|b| !b.is_empty()) else {
            return Ok(None);
        };
        let clip = &Clip::of(&bounds);
        let mut painter = Painter {
            shading,
            bounds,
            clip,
            canvas: self.new_canvas(clip, NOTHING)?,
            mem: &self.mem,
        };
        mesh.each(&mut self.meter, &self.mem, |meter, points, values| {
            if let [a, b, c] = *points {
                return painter.triangle([a, b, c], values, meter);
            }
            let net = NET.map(|curve| curve.map(|i| points[i]));
            let whole = ([0.0, 1.0], [0.0, 1.0]);
            painter.patch(&net, values, whole, PATCH_DEPTH, meter)
        })?;
        Picture::new(area, painter.canvas, &mut self.meter).map(Some)
    }
}
