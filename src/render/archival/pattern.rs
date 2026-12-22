//! Patterns as colours (ISO 32000-1 8.7): tiling patterns, and shadings as patterns and by `sh`.
//!
//! The cell of a tiling pattern is drawn once, on a canvas of its own, and its pixels are repeated.
//! Each tile has the exact place that the steps and the matrix give it, rounded to a whole pixel.
//! So a tile is off by half a pixel at most, however many are before it, and two that touch leave
//! no gap: a pixel that the cell touches is a pixel of it.
//!
//! The tiles are painted as one object, and the cell is a transparency group (11.6.7). In the
//! Normal blend mode it does not matter what is below it, and any other mode in it is refused.

use super::blend::{both, mix, unmix};
use super::group::PAPER;
use super::scan::cells;
use super::shading::Shading;
use super::*;
use crate::image::Rect;
use crate::render::page::Subpath;
use std::cell::RefCell;
use std::ops::RangeInclusive;

const WHAT: &str = "pattern";

/// The pattern of a current colour.
pub(super) struct Pattern {
    paint: Paint,
    /// The last [`Picture`] of it.
    // ponytail: each `scn` reads the pattern anew and loses this. A cache by object and matrix
    // would help a page that goes back and forth between large ones.
    picture: RefCell<Option<Rc<Picture>>>,
}

enum Paint {
    Tiling(Box<Tiling>),
    Shading(Box<Shading>),
}

struct Tiling {
    cell: StreamDict,
    /// The object number of the cell.
    id: i64,
    /// Where the resources that it lacks are looked for.
    scope: i64,
    /// What it starts with. The clip is that of the page.
    start: State,
    /// Left, bottom, right and top of the cell.
    bbox: [f64; 4],
    /// From one tile to the next, both above 0.
    step: [f64; 2],
    from_page: Matrix,
    /// Whether overprint keeps something below it.
    overprints: bool,
    _held: Held,
}

impl Tiling {
    /// The columns and the rows of the tiles that can be on the pixels `r`, charged.
    fn tiles(&self, r: &Rect, meter: &mut Meter<'_>) -> Flow<[RangeInclusive<i64>; 2]> {
        // Half of the pixels, and half of one more for the rounding of the place of a tile.
        let half = |n: i64| n as f64 / 2.0 + 0.51;
        let (hx, hy) = (half(r.dx()), half(r.dy()));
        let (x, y) = ((r.x0 + r.x1) as f64 / 2.0, (r.y0 + r.y1) as f64 / 2.0);
        let (x, y) = self.from_page.apply(x, y);
        let m = &self.from_page.0;
        let (rx, ry) = (
            hx * m[0].abs() + hy * m[2].abs(),
            hx * m[1].abs() + hy * m[3].abs(),
        );
        let [left, bottom, right, top] = self.bbox;
        let [dx, dy] = self.step;
        let columns = [(x - rx - right) / dx, (x + rx - left) / dx];
        let rows = [(y - ry - top) / dy, (y + ry - bottom) / dy];

        // A tile past the largest coordinate has no exact place.
        let [a, b, c, d, ..] = self.start.ctm.0;
        let far = |ends: &[f64; 2], step: f64| {
            let most = ends[0].abs().max(ends[1].abs()) * step;
            !ends.iter().all(|v| v.is_finite()) || most > MAX_COORDINATE
        };
        if far(&columns, dx * a.abs().max(b.abs())) || far(&rows, dy * c.abs().max(d.abs())) {
            return refuse("coordinate");
        }
        let ends = [columns, rows].map(|[first, last]| [first.ceil(), last.floor()]);
        let count = |[first, last]: [f64; 2]| (last - first + 1.0).max(0.0);
        meter.charge((count(ends[0]) * count(ends[1])) as i64)?;
        Ok(ends.map(|[first, last]| first as i64..=last as i64))
    }

    /// How far a tile is from the cell, in pixels.
    fn shift(&self, column: i64, row: i64) -> (i64, i64) {
        let (x, y) = (column as f64 * self.step[0], row as f64 * self.step[1]);
        let [a, b, c, d, ..] = self.start.ctm.0;
        let whole = |v: f64| snap(v).round() as i64;
        (whole(x * a + y * c), whole(x * b + y * d))
    }

    /// The colour and the alpha of all tiles at a pixel. `cell` gives the pixels of the cell.
    fn at(
        &self,
        (x, y): (i64, i64),
        cell: impl Fn(i64, i64) -> [u8; 4],
        meter: &mut Meter<'_>,
    ) -> Flow<Option<[u8; 4]>> {
        let [columns, rows] = self.tiles(&Rect::new(x, y, x + 1, y + 1), meter)?;
        let (mut rgb, mut alpha) = (PAPER, 0);
        // Tiles that do not overlap can share pixels, as their places are whole pixels and each
        // marks what it touches. The last one has such a pixel, so that no line shows there.
        let [left, bottom, right, top] = self.bbox;
        let apart = right - left <= self.step[0] && top - bottom <= self.step[1];
        for row in rows {
            for column in columns.clone() {
                let (dx, dy) = self.shift(column, row);
                let [r, g, b, own] = cell(x - dx, y - dy);
                if own != 0 {
                    if apart {
                        (rgb, alpha) = (PAPER, 0);
                    }
                    mix(&mut rgb, unmix([r, g, b], PAPER, own), own);
                    alpha = both(alpha, own);
                }
            }
        }
        if alpha == 0 {
            return Ok(None);
        }
        let [r, g, b] = unmix(rgb, PAPER, alpha);
        Ok(Some([r, g, b, alpha]))
    }
}

impl Pattern {
    fn new(paint: Paint) -> Pattern {
        Pattern {
            paint,
            picture: RefCell::new(None),
        }
    }

    /// Whether overprint keeps something below a paint with it.
    pub(super) fn overprints(&self) -> bool {
        match &self.paint {
            Paint::Tiling(t) => t.overprints,
            Paint::Shading(s) => s.overprints(),
        }
    }
}

/// What was drawn for a pattern: the cell of a tiling, or a shading that is a mesh.
pub(super) struct Picture {
    /// The pixels of the page that it is enough for.
    area: Rect,
    canvas: Canvas,
    /// Something in it is neither opaque nor empty.
    partial: bool,
}

impl Picture {
    pub(super) fn new(area: Rect, canvas: Canvas, meter: &mut Meter<'_>) -> Flow<Picture> {
        let (pixels, _) = canvas.image.pix.as_chunks::<4>();
        // Far cheaper than painting.
        meter.charge(pixels.len() as i64 / 8 + 1)?;
        let partial = pixels.iter().any(|p| !matches!(p[3], 0 | u8::MAX));
        Ok(Picture {
            area,
            canvas,
            partial,
        })
    }
}

/// What gives a paint its colours.
#[derive(Clone)]
pub(super) struct Source {
    pattern: Rc<Pattern>,
    picture: Option<Rc<Picture>>,
}

impl Source {
    pub(super) fn pattern(&self) -> *const Pattern {
        Rc::as_ptr(&self.pattern)
    }

    /// Whether it can leave something of what is below it to be seen, where it paints.
    pub(super) fn partial(&self) -> bool {
        self.picture.as_ref().is_some_and(|p| p.partial)
    }

    /// The colour and the alpha of a pixel, `None` where nothing is painted.
    pub(super) fn at(&self, x: i64, y: i64, meter: &mut Meter<'_>) -> Flow<Option<[u8; 4]>> {
        let drawn = |x: i64, y: i64| {
            let image = self.picture.as_ref().map(|p| &p.canvas.image);
            let pixel = image.and_then(|i| i.pixel(x, y)?.first_chunk::<4>());
            pixel.copied().unwrap_or(NOTHING)
        };
        match &self.pattern.paint {
            Paint::Tiling(t) => t.at((x, y), drawn, meter),
            Paint::Shading(s) => {
                let color = s.at(x, y, drawn(x, y), meter)?;
                Ok(color.map(|[r, g, b]| [r, g, b, u8::MAX]))
            }
        }
    }
}

/// The pixels that the box around `points`, which are some, overlaps: at least one.
pub(super) fn pixels_around(points: &[Point]) -> Rect {
    let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for p in points {
        let (x, y) = (snap(p.x), snap(p.y));
        lo = [lo[0].min(x), lo[1].min(y)];
        hi = [hi[0].max(x), hi[1].max(y)];
    }
    let (x0, x1) = cells(lo[0], hi[0], true);
    let (y0, y1) = cells(lo[1], hi[1], true);
    Rect::new(x0, y0, x1, y1)
}

/// The pixels of both. It can be empty.
pub(super) fn overlap(a: &Rect, b: &Rect) -> Rect {
    Rect {
        x0: a.x0.max(b.x0),
        y0: a.y0.max(b.y0),
        x1: a.x1.min(b.x1),
        y1: a.y1.min(b.y1),
    }
}

/// The least rectangle with the pixels of both.
pub(super) fn around(a: Option<Rect>, b: Rect) -> Rect {
    let a = a.unwrap_or(b);
    Rect {
        x0: a.x0.min(b.x0),
        y0: a.y0.min(b.y0),
        x1: a.x1.max(b.x1),
        y1: a.y1.max(b.y1),
    }
}

impl Raster<'_> {
    /// The colour that the operands of `sc` or `scn` name in `space`. The stream that they are in
    /// started with `start`.
    pub(super) fn ink(
        &mut self,
        space: Space,
        ops: &[Token<'_>],
        start: &State,
        scope: i64,
    ) -> Flow<Ink> {
        let Space::Pattern(base) = &space else {
            return Ink::of(space, ops, &mut self.meter);
        };
        let Some((last, tint)) = ops.split_last() else {
            return refuse("operand");
        };
        let raw = self.resource(scope, b"Pattern", name(std::slice::from_ref(last))?)?;
        let pattern = self.pattern(&raw, base.as_deref(), tint, start, scope)?;
        Ok(Ink {
            space,
            pattern: Some(Rc::new(pattern)),
            ..Ink::black()
        })
    }

    /// The pattern `raw`. `tint` is the colour of an uncoloured one, in the space `base`.
    fn pattern(
        &mut self,
        raw: &Object,
        base: Option<&Space>,
        tint: &[Token<'_>],
        start: &State,
        scope: i64,
    ) -> Flow<Pattern> {
        let (o, held) = self.resolve(raw)?;
        let dict = match &o {
            Object::Dict(d) => d,
            Object::Stream(sd) => &sd.dict,
            _ => return refuse(WHAT),
        };
        let kind = self.d.strict_int(dict, b"PatternType")?;
        let matrix = self.entry_numbers::<6>(dict, b"Matrix", WHAT)?;
        let mut gs = start.clone();
        gs.start_group();
        gs.ctm = finite(matrix.map_or(IDENTITY, Matrix).mul(&start.ctm))?;
        let paint = match (o, kind) {
            (Object::Stream(cell), Some(1)) => {
                gs.knockout = false;
                gs.cell = true;
                let overprints = self.paint_type(&cell.dict, base, tint, &mut gs)?;
                let bbox = self.entry_numbers::<4>(&cell.dict, b"BBox", WHAT)?;
                let dx = self.d.strict_number(&cell.dict, b"XStep")?;
                let dy = self.d.strict_number(&cell.dict, b"YStep")?;
                let (Some([x0, y0, x1, y1]), Some(dx), Some(dy)) = (bbox, dx, dy) else {
                    return refuse(WHAT);
                };
                // `/TilingType` says how to trade the exact steps for equal cells. All are exact.
                if x0 == x1 || y0 == y1 || dx == 0.0 || dy == 0.0 {
                    return refuse(WHAT);
                }
                Paint::Tiling(Box::new(Tiling {
                    cell: *cell,
                    id: self.d.identify(raw),
                    scope,
                    bbox: [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)],
                    // Down or up, it is the same grid.
                    step: [dx.abs(), dy.abs()],
                    from_page: inverse(&gs.ctm)?,
                    start: gs,
                    overprints,
                    _held: held,
                }))
            }
            (Object::Dict(dict), Some(2)) => {
                if !tint.is_empty() {
                    return refuse("operand");
                }
                let Some(shading) = dict.find(b"Shading") else {
                    return refuse(WHAT);
                };
                let shading = self.shading(shading, &gs.ctm, true)?;
                if let Some(raw) = dict.find(b"ExtGState").filter(|o| !o.is_null()) {
                    // Only what changes nothing of a shading that is painted.
                    gs.overprint = false;
                    gs.alpha_is_shape = false;
                    self.set_gstate(raw, &mut gs, scope, self.depth)?;
                    if gs.overprint || gs.alpha_is_shape || !gs.plain(gs.fill_alpha) {
                        return refuse("ext-gstate");
                    }
                }
                Paint::Shading(Box::new(shading))
            }
            _ => return refuse(WHAT),
        };
        Ok(Pattern::new(paint))
    }

    /// Applies the `/PaintType` of the cell `dict` to what it starts with, and tells whether
    /// overprint keeps something below it. What a coloured cell paints is not known here.
    fn paint_type(
        &mut self,
        dict: &Dict,
        base: Option<&Space>,
        tint: &[Token<'_>],
        gs: &mut State,
    ) -> Flow<bool> {
        match (self.d.strict_int(dict, b"PaintType")?, base) {
            (Some(1), _) if tint.is_empty() => Ok(true),
            (Some(1), _) => refuse("operand"),
            (Some(2), Some(base)) => {
                let ink = Ink::of(base.clone(), tint, &mut self.meter)?;
                gs.fill = ink.clone();
                gs.stroke = ink;
                gs.uncolored = Some("pattern-color");
                Ok(gs.fill.overprints())
            }
            _ => refuse(WHAT),
        }
    }

    /// What gives a paint in `ink` its colours, `None` when it has only one.
    pub(super) fn source(&mut self, ink: &Ink) -> Flow<Option<Source>> {
        let Some(pattern) = ink.pattern()? else {
            return Ok(None);
        };
        let area = self.canvas.image.rect;
        self.source_of(Rc::clone(pattern), area).map(Some)
    }

    /// The colours of `pattern` for the pixels `area` of the canvas.
    fn source_of(&mut self, pattern: Rc<Pattern>, area: Rect) -> Flow<Source> {
        let last = pattern.picture.borrow_mut().take();
        let mut picture = last.filter(|p| overlap(&p.area, &area) == area);
        if picture.is_none() {
            let drawn = match &pattern.paint {
                Paint::Tiling(t) => Some(self.cell(t, area)?),
                Paint::Shading(s) => self.mesh(s, area)?,
            };
            picture = drawn.map(Rc::new);
        }
        *pattern.picture.borrow_mut() = picture.clone();
        Ok(Source { pattern, picture })
    }

    /// Draws the cell of `t`: all of it, or as much as its tiles show on the pixels `area`.
    fn cell(&mut self, t: &Tiling, area: Rect) -> Flow<Picture> {
        self.nest(self.depth)?;
        let [x0, y0, x1, y1] = t.bbox;
        let corner = |x: f64, y: f64| device(&t.start.ctm, x, y);
        let corners = vec![
            corner(x0, y0)?,
            corner(x1, y0)?,
            corner(x1, y1)?,
            corner(x0, y1)?,
        ];
        let mut bounds = pixels_around(&corners);
        if bounds.dx() > area.dx() || bounds.dy() > area.dy() {
            let mut shown = None;
            let [columns, rows] = t.tiles(&area, &mut self.meter)?;
            for row in rows {
                for column in columns.clone() {
                    let (dx, dy) = t.shift(column, row);
                    let moved = Rect {
                        x0: area.x0 - dx,
                        y0: area.y0 - dy,
                        x1: area.x1 - dx,
                        y1: area.y1 - dy,
                    };
                    let part = overlap(&bounds, &moved);
                    if !part.is_empty() {
                        shown = Some(around(shown, part));
                    }
                }
            }
            // Without a tile on the page nothing is visible, but the cell still has to be sound.
            bounds = shown.unwrap_or_default();
        }
        let (w, h) = (bounds.dx(), bounds.dy());
        check("raster-side", w.max(h), self.lim.raster_side())?;
        let pixels = w.saturating_mul(h);
        check("raster-pixels", pixels, self.lim.raster_pixels())?;

        let clip = Clip::of(&bounds);
        let canvas = self.new_canvas(&clip, NOTHING)?;
        let page = std::mem::replace(&mut self.canvas, canvas);
        let quad = Subpath {
            pts: corners,
            closed: true,
        };
        let mut gs = t.start.clone();
        let (meter, mem) = (&mut self.meter, &self.mem);
        gs.clip = clip.intersect(&[quad], false, meter, mem)?;
        self.run_form(&t.cell, t.id, gs, t.scope, self.depth)?;
        let canvas = std::mem::replace(&mut self.canvas, page);
        Picture::new(area, canvas, &mut self.meter)
    }

    /// Paints the shading `name` on all that the clip shows (ISO 32000-1 8.7.4.2). Its
    /// `/Background` has no part in it.
    pub(super) fn shade(&mut self, name: &[u8], gs: &State, scope: i64) -> Flow<()> {
        let raw = self.resource(scope, b"Shading", name)?;
        let shading = self.shading(&raw, &gs.ctm, false)?;
        // As for a fill.
        if gs.overprint && shading.overprints() {
            return refuse("overprint");
        }
        // Not visible: the clip hides all of it.
        if gs.clip.is_empty() {
            return Ok(());
        }
        let (x0, y0, x1, y1) = gs.clip.bounds();
        let pattern = Pattern::new(Paint::Shading(Box::new(shading)));
        let source = self.source_of(Rc::new(pattern), Rect::new(x0, y0, x1, y1))?;
        let brush = self.brush_of(Some(source), [0, 0, 0, gs.fill_alpha], gs)?;
        let (canvas, clip, mask) = (&mut self.canvas, &gs.clip, gs.mask.as_deref());
        for y in y0..y1 {
            self.meter.charge(x1 - x0)?;
            paint(canvas, clip, mask, &brush, &mut self.meter, (y, x0, x1))?;
        }
        Ok(())
    }
}
