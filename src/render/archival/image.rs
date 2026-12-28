//! Images: image XObjects, inline images, stencil masks and the masks of images.
//!
//! A sample is a rectangle on the page, and the image fills the unit square of user space (ISO
//! 32000-1 8.9.5). Every pixel takes the samples that lie in it: their average, except for an image
//! of black and white and for a stencil, where one inked sample marks the pixel, so that no thin
//! line is lost. When the image is scaled up a pixel takes the sample at its centre. White of an
//! image of black and white does not paint a pixel that the image covers only in part, so that it
//! does not erase the line of the strip beside it.
//!
//! An image is decoded each time it is drawn. `Limits::max_raster_work` bounds the repeats.

mod jpx;

use super::blend::times;
use super::color::device_space;
use super::function::MAX_VALUES;
use super::*;
use crate::dct;
use crate::extract::decode_dct;
use crate::image::Image;
use crate::jbig2::segment_decode;
use crate::render::page::Subpath;
use pdf::Bytes;
use pdf::filter::gojpeg::{self, GoImage};
use pdf::filter::{
    ASCII_HEX, ASCII85, CCITT_FAX, DCT, FLATE, JBIG2, JPX, LZW, Parms, RUN_LENGTH, new_filter,
};
use pdf::object::string::hex_encode;
use pdf::object::{PdfFilter, StreamDict};

pub(crate) use jpx::jpx_image;

/// How far, in pixels, an edge of an image may lean and still count as upright.
const LEAN: f64 = 1.0 / 16.0;

/// Bytes past the last sample that are let through: writers add line ends and padding.
pub(super) const TRAILING_BYTES: usize = 1 << 16;

/// What each dictionary and region of a JBIG2 image is charged for besides what it decodes: the
/// contexts of its arithmetic decoder.
const JBIG2_SEGMENT_WORK: i64 = 1 << 16;

/// The most an object read from an inline image dictionary costs for each byte of its text: a
/// dictionary of one entry takes a whole node of the tree, some 600 bytes for 7 of text.
const INLINE_OBJECT_BYTES: u64 = 128;

/// How deep arrays and dictionaries nest in an inline image dictionary.
const INLINE_DEPTH: usize = 4;

/// What a stream of samples is read as.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    Picture,
    /// An `/ImageMask`: black is where it paints.
    Stencil,
    /// An `/SMask`: white is where it is opaque.
    Soft,
}

/// Decoded samples.
struct Samples {
    /// The bits of a sample: 1, 2, 4, 8 or 16.
    bits: usize,
    /// The samples from one pixel to the next: a colour JPEG is decoded with an alpha channel.
    step: usize,
    /// The bytes from one row to the next.
    stride: usize,
    /// The codec stores the complement.
    inverted: bool,
    data: Bytes,
}

impl Samples {
    fn get(&self, x: usize, y: usize, c: usize) -> u32 {
        let i = x * self.step + c;
        let row = y * self.stride;
        let byte = |at: usize| u32::from(self.data.get(row + at).copied().unwrap_or(0));
        let v = match self.bits {
            16 => (byte(2 * i) << 8) | byte(2 * i + 1),
            8 => byte(i),
            bits => (byte(i * bits / 8) >> (8 - bits - i * bits % 8)) & ((1 << bits) - 1),
        };
        if self.inverted {
            ((1 << self.bits) - 1) - v
        } else {
            v
        }
    }
}

/// The largest index into the tables of [`Colors`] for samples of `bits` bits. Samples of 16 bits
/// are rounded to 8.
fn max_index(bits: usize) -> usize {
    (1 << bits.min(8)) - 1
}

/// The colours of the sample values.
enum Colors {
    /// One component: the colour of each value.
    Table(Vec<[u8; 3]>),
    /// More: what each value of each component stands for.
    // ponytail: the colour of every sample read is worked out anew, which for DeviceN is a run of
    // its function. A table of the colours met would help an image of few of them.
    Levels {
        space: Space,
        levels: Vec<Vec<f64>>,
        _held: Held,
    },
}

/// The samples that fall on one column or row of pixels, with the part of the first and of the last
/// that does.
#[derive(Clone, Copy)]
struct Span {
    first: usize,
    last: usize,
    head: f64,
    tail: f64,
}

impl Span {
    fn weight(&self, i: usize) -> f64 {
        if i == self.first {
            self.head
        } else if i == self.last {
            self.tail
        } else {
            1.0
        }
    }
}

/// The columns or rows of pixels that an upright image covers.
#[derive(Clone, Copy)]
struct Axis {
    lo: i64,
    hi: i64,
    /// The first sample is at `hi`.
    back: bool,
    /// The pixels that the image covers all of, from the first to the one past the last.
    whole: (i64, i64),
}

impl Axis {
    /// From the device coordinates of the start of the first sample and the end of the last. Both
    /// are rounded to the nearest pixel boundary, so that the strips of a page leave no gap. Only
    /// strips under a pixel wide can share one. `far` is the far edge of the clip.
    fn new(from: f64, to: f64, far: i64) -> Axis {
        let (from, to) = (snap(from), snap(to));
        let (min, max) = (from.min(to), from.max(to));
        let (mut lo, mut hi) = ((min + 0.5).floor() as i64, (max + 0.5).floor() as i64);
        // At least one pixel, and one inside for an image without width on the far edge.
        if lo == hi {
            lo = min.floor() as i64;
            if min == max && lo == far {
                lo -= 1;
            }
            hi = lo + 1;
        }
        Axis {
            lo,
            hi,
            back: from > to,
            whole: (min.ceil() as i64, max.floor() as i64),
        }
    }

    /// The samples, of `n`, on each of the pixels `shown`, which are inside. With `whole` each
    /// sample is on one pixel only.
    fn spans(&self, n: usize, shown: (i64, i64), whole: bool) -> Flow<Vec<Span>> {
        let mut spans = Vec::new();
        spans.try_reserve_exact(usize::try_from(shown.1 - shown.0).unwrap_or(0))?;
        let (n, len) = (n as i128, i128::from(self.hi - self.lo));
        for x in shown.0..shown.1 {
            let k = if self.back {
                self.hi - 1 - x
            } else {
                x - self.lo
            };
            // The pixel runs from start / len to end / len, in samples.
            let k = i128::from(k);
            let (start, end) = (k * n, (k + 1) * n);
            let (first, last, head, tail) = if n <= len {
                let at = (start + end) / (2 * len);
                (at, at, 1.0, 1.0)
            } else if whole {
                // The samples whose centre is on the pixel: at least one, as it is wider.
                let from = |v: i128| (2 * v + len - 1) / (2 * len);
                (from(start), from(end) - 1, 1.0, 1.0)
            } else {
                let part = |v: i128| v as f64 / len as f64;
                let (head, tail) = (len - start % len, (end - 1) % len + 1);
                (start / len, (end - 1) / len, part(head), part(tail))
            };
            let index = |v: i128| usize::try_from(v).unwrap_or(0);
            spans.push(Span {
                first: index(first),
                last: index(last),
                head,
                tail,
            });
        }
        Ok(spans)
    }
}

/// Where the unit square lies.
struct Place {
    ctm: Matrix,
    /// The pixels of the square that the clip shows.
    clip: Clip,
    /// The columns and the rows of an image that is upright or on its side.
    axes: Option<(Axis, Axis)>,
    /// It is on its side: each column of pixels is a row of samples.
    on_side: bool,
}

/// Which samples are on a pixel.
enum Grid {
    Upright {
        /// The first column and row of the spans.
        origin: (i64, i64),
        columns: Vec<Span>,
        rows: Vec<Span>,
        on_side: bool,
        /// [`Axis::whole`] of the columns and of the rows.
        whole: [(i64, i64); 2],
        _held: Held,
    },
    /// Turned by another angle, or sheared.
    Turned {
        to_page: Matrix,
        from_page: Matrix,
        size: (usize, usize),
    },
}

/// Half the width and height, in samples, of the box around a pixel of a turned image.
fn reach(from_page: &Matrix) -> (f64, f64) {
    let m = &from_page.0;
    let rx = (m[0].abs() + m[2].abs()) / 2.0;
    let ry = (m[1].abs() + m[3].abs()) / 2.0;
    (rx, ry)
}

impl Grid {
    /// The columns and the rows of samples on the pixel of an upright image, if it is on one.
    fn upright(&self, (x, y): (i64, i64)) -> Option<(Span, Span)> {
        let Grid::Upright {
            origin,
            columns,
            rows,
            on_side,
            ..
        } = self
        else {
            return None;
        };
        let at = |spans: &[Span], i: i64| {
            let i = usize::try_from(i).ok()?;
            spans.get(i).copied()
        };
        let across = at(columns, x - origin.0)?;
        let down = at(rows, y - origin.1)?;
        Some(if *on_side {
            (down, across)
        } else {
            (across, down)
        })
    }

    /// Whether the image covers all of the pixel.
    fn covers(&self, (x, y): (i64, i64)) -> bool {
        match self {
            Grid::Upright { whole, .. } => {
                let [across, down] = whole;
                (across.0..across.1).contains(&x) && (down.0..down.1).contains(&y)
            }
            Grid::Turned {
                from_page,
                size: (w, h),
                ..
            } => {
                let (cx, cy) = from_page.apply(x as f64 + 0.5, y as f64 + 0.5);
                let (rx, ry) = reach(from_page);
                let inside = |c: f64, r: f64, n: usize| c - r >= -1e-6 && c + r <= n as f64 + 1e-6;
                inside(cx, rx, *w) && inside(cy, ry, *h)
            }
        }
    }

    /// Calls `f` with the meter and the column, the row and the weight of each sample on the pixel.
    /// Each row is charged first.
    fn each(
        &self,
        (x, y): (i64, i64),
        meter: &mut Meter<'_>,
        mut f: impl FnMut(&mut Meter<'_>, usize, usize, f64) -> Flow<()>,
    ) -> Flow<()> {
        match self {
            Grid::Upright { .. } => {
                let Some((across, down)) = self.upright((x, y)) else {
                    return Ok(());
                };
                for r in down.first..=down.last {
                    meter.charge((across.last - across.first) as i64 + 1)?;
                    let weight = down.weight(r);
                    for c in across.first..=across.last {
                        f(meter, c, r, weight * across.weight(c))?;
                    }
                }
            }
            Grid::Turned {
                to_page,
                from_page,
                size: (w, h),
            } => {
                // The box around the pixel in samples, a little wide, and of those in it the ones
                // whose centre is on the pixel. A sample is on one pixel only.
                let (cx, cy) = from_page.apply(x as f64 + 0.5, y as f64 + 0.5);
                let (rx, ry) = reach(from_page);
                let range = |centre: f64, r: f64, n: usize| {
                    let first = (centre - r - 0.5).floor().max(0.0) as usize;
                    let last = (centre + r - 0.5).ceil().min(n as f64 - 1.0);
                    let end = if last < 0.0 { 0 } else { last as usize + 1 };
                    first..end
                };
                let across = range(cx, rx, *w);
                let mut any = false;
                for r in range(cy, ry, *h) {
                    meter.charge(across.len() as i64 + 1)?;
                    for c in across.clone() {
                        let (px, py) = to_page.apply(c as f64 + 0.5, r as f64 + 0.5);
                        if (px.floor(), py.floor()) == (x as f64, y as f64) {
                            any = true;
                            f(meter, c, r, 1.0)?;
                        }
                    }
                }
                if !any {
                    let near = |v: f64, n: usize| (v.max(0.0) as usize).min(n - 1);
                    f(meter, near(cx, *w), near(cy, *h), 1.0)?;
                }
            }
        }
        Ok(())
    }
}

/// An image, or a mask, ready to be read pixel by pixel.
struct Layer {
    samples: Samples,
    colors: Colors,
    /// A sample of black marks its pixel.
    ink: bool,
    /// The colour space names colorants.
    spot: bool,
    /// The range of each component that is not painted: a colour key mask.
    key: Option<Vec<(u32, u32)>>,
    grid: Grid,
}

impl Layer {
    fn color(&self, x: usize, y: usize, meter: &mut Meter<'_>) -> Flow<[u8; 3]> {
        let index = |c: usize| {
            let v = self.samples.get(x, y, c) as usize;
            if self.samples.bits == 16 {
                (v * 255 + 32767) / 65535
            } else {
                v
            }
        };
        match &self.colors {
            Colors::Table(t) => Ok(t.get(index(0)).copied().unwrap_or_default()),
            Colors::Levels { space, levels, .. } => {
                let mut v = [0.0; MAX_VALUES];
                for (c, (v, level)) in v.iter_mut().zip(levels).enumerate() {
                    *v = level.get(index(c)).copied().unwrap_or(0.0);
                }
                space.color(&v[..levels.len()], meter)
            }
        }
    }

    fn keyed(&self, x: usize, y: usize) -> bool {
        let inside = |c: usize, (lo, hi): &(u32, u32)| {
            let v = self.samples.get(x, y, c);
            (*lo..=*hi).contains(&v)
        };
        self.key.as_ref().is_some_and(|key| {
            let mut ranges = key.iter().enumerate();
            ranges.all(|(c, range)| inside(c, range))
        })
    }

    /// [`Layer::pixel`] for an upright image of 8 bits with the table `t` and no colour key, as
    /// most scans are: the same charges and the same sums in the same order, without the choices
    /// made for each sample.
    fn table_pixel(
        &self,
        t: &[[u8; 3]],
        at: (i64, i64),
        meter: &mut Meter<'_>,
    ) -> Flow<Option<[u8; 3]>> {
        let Some((across, down)) = self.grid.upright(at) else {
            return Ok(None);
        };
        let Samples {
            step, stride, data, ..
        } = &self.samples;
        let (step, data): (usize, &[u8]) = (*step, data);
        let color = |i: usize| {
            let v = data.get(i).copied().unwrap_or(0);
            t.get(usize::from(v)).copied().unwrap_or_default()
        };
        // The colour of one sample is its own average.
        if across.first == across.last && down.first == down.last {
            meter.charge(1)?;
            return Ok(Some(color(down.first * stride + across.first * step)));
        }
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for r in down.first..=down.last {
            meter.charge((across.last - across.first) as i64 + 1)?;
            let weight = down.weight(r);
            for c in across.first..=across.last {
                let weight = weight * across.weight(c);
                for (sum, v) in sum.iter_mut().zip(color(r * stride + c * step)) {
                    *sum += weight * f64::from(v);
                }
                total += weight;
            }
        }
        Ok((total != 0.0).then(|| sum.map(|v| (v / total).round() as u8)))
    }

    /// The colour of a pixel; `None` where the colour key leaves nothing of it.
    fn pixel(&self, at: (i64, i64), meter: &mut Meter<'_>) -> Flow<Option<[u8; 3]>> {
        if let Colors::Table(t) = &self.colors
            && let Grid::Upright { .. } = self.grid
            && self.samples.bits == 8
            && !self.samples.inverted
            && self.key.is_none()
            && !self.ink
        {
            return self.table_pixel(t, at, meter);
        }
        let mut black = false;
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        self.grid.each(at, meter, |meter, x, y, weight| {
            if self.keyed(x, y) {
                return Ok(());
            }
            let rgb = self.color(x, y, meter)?;
            black |= rgb == [0; 3];
            for (sum, v) in sum.iter_mut().zip(rgb) {
                *sum += weight * f64::from(v);
            }
            total += weight;
            Ok(())
        })?;
        Ok(if total == 0.0 {
            None
        } else if self.ink && black {
            Some([0; 3])
        } else if self.ink && !self.grid.covers(at) {
            None
        } else {
            Some(sum.map(|v| (v / total).round() as u8))
        })
    }
}

impl Raster<'_> {
    /// Draws the inline image `tok`.
    pub(super) fn inline_image(&mut self, tok: &Token<'_>, gs: &State, scope: i64) -> Flow<()> {
        let size = (tok.dict.len() as u64).saturating_mul(INLINE_OBJECT_BYTES);
        let _held = self.mem.charge(size)?;
        let mut lexer = Lexer::new(tok.dict);
        let mut dict = Dict::default();
        while let Some(key) = inline_token(&mut lexer)? {
            let (Kind::Name, Some(value)) = (key.kind, inline_token(&mut lexer)?) else {
                return refuse("image");
            };
            let value = inline_object(&mut lexer, value, INLINE_DEPTH)?;
            let key = inline_key(&key.text).to_vec();
            if dict.0.insert(key, value).is_some() {
                return refuse("image");
            }
        }

        match dict.find_mut(b"ColorSpace") {
            Some(Object::Name(n)) => match inline_space(n) {
                Some(full) => *n = full.to_vec(),
                None if device_space(n).is_some() => {}
                None => {
                    let named = self.resource(scope, b"ColorSpace", n)?;
                    dict.set(b"ColorSpace", named);
                }
            },
            // The family, and the base of an indexed space.
            Some(Object::Array(a)) => {
                for o in a.iter_mut().take(2) {
                    if let Object::Name(n) = o
                        && let Some(full) = inline_space(n)
                    {
                        *n = full.to_vec();
                    }
                }
            }
            _ => {}
        }

        let filters: &[Object] = match dict.find(b"Filter") {
            None | Some(Object::Null) => &[],
            Some(Object::Array(a)) => a,
            Some(o) => std::slice::from_ref(o),
        };
        let mut pipeline = Vec::new();
        for f in filters {
            let Object::Name(n) = f else {
                return refuse("image");
            };
            pipeline.push(PdfFilter {
                name: inline_filter(n).to_vec(),
                decode_parms: None,
            });
        }
        // The lexer found the end of filtered data by a search for EI. One inside the data, or a
        // line feed that is left of a CR LF after ID, means that the data is not what it took.
        if let Some(f) = pipeline.first() {
            let ends = |w: &[u8]| w.starts_with(b"EI") && w.last().is_some_and(is_space);
            let text = f.name == ASCII85 || f.name == ASCII_HEX;
            if !text && (tok.data.starts_with(b"\n") || tok.data.windows(3).any(ends)) {
                return refuse("image-data");
            }
        } else if tok.damaged && tok.data.starts_with(b"\n") {
            // The same line feed, in front of samples whose end was not where their number puts
            // it. It moves them all by a byte, and the last one is taken for white space.
            return refuse("image-data");
        }
        let mut sd = StreamDict::new(dict, 0, None, None, pipeline);
        sd.raw = Some(self.mem.bytes_from(tok.data, 0)?);
        self.draw_image(sd, gs, true)
    }

    /// Draws the image `sd` on the unit square.
    pub(super) fn draw_image(&mut self, sd: StreamDict, gs: &State, inline: bool) -> Flow<()> {
        // The clip hides all of it.
        let Some(place) = self.place(gs)? else {
            return Ok(());
        };
        let stencil = self.d.strict_bool(&sd.dict, b"ImageMask")?;
        let stencil = stencil.unwrap_or(false);
        if let Some(what) = gs.uncolored
            && !stencil
        {
            return refuse(what);
        }
        // As for a fill.
        if stencil && gs.overprint && gs.fill.overprints() {
            return refuse("overprint");
        }

        let mut key = None;
        let soft = self.entry(&sd.dict, b"SMask")?;
        let hard = self.entry(&sd.dict, b"Mask")?;
        let own_mask = soft.is_some() || hard.is_some();
        let mut mask = match (soft, hard) {
            (None, None) => None,
            _ if stencil => return refuse("image"),
            // A soft mask overrides the other (ISO 32000-1 11.6.5.3).
            (Some((Object::Stream(m), _held)), _) => {
                Some((self.layer(*m, Role::Soft, &place, false)?, Role::Soft))
            }
            (None, Some((Object::Stream(m), _held))) => {
                let layer = self.layer(*m, Role::Stencil, &place, false)?;
                Some((layer, Role::Stencil))
            }
            (None, Some((Object::Array(a), held))) => {
                key = Some((a, held));
                None
            }
            _ => return refuse("image"),
        };
        let mut picture = None;
        if stencil {
            let layer = self.layer(sd, Role::Stencil, &place, inline)?;
            mask = Some((layer, Role::Stencil));
        } else {
            let mut layer = self.layer(sd, Role::Picture, &place, inline)?;
            // An image of CMYK has a value for each of its inks, so nothing is kept below it.
            if gs.overprint && layer.spot {
                return refuse("overprint");
            }
            if let Some((key, _held)) = key {
                self.set_color_key(&mut layer, &key)?;
            }
            picture = Some(layer);
        }

        let mut source = None;
        if stencil {
            source = self.source(&gs.fill)?;
        }
        let soft = matches!(mask, Some((_, Role::Soft)));
        let partial = source.as_ref().is_some_and(Source::partial);
        if gs.knockout && (soft || partial || !gs.plain(gs.fill_alpha)) {
            return refuse("knockout-group");
        }
        // A mask of the image, soft, explicit or colour key, overrides the soft mask of the
        // graphics state (ISO 32000-1 11.6.4.3).
        let through = gs.mask.as_deref().filter(|_| !own_mask);

        let [r, g, b, _] = gs.fill.rgba;
        let (x0, y0, x1, y1) = place.clip.bounds();
        for y in y0..y1 {
            self.meter.charge(x1 - x0)?;
            let shown = place.clip.row(y, x0, x1);
            let Some(mut row) = self.canvas.row(y, x0, x1, through) else {
                return refuse("coordinate");
            };
            for (i, x) in (x0..x1).enumerate() {
                if shown.is_some_and(|on| on.get(i) != Some(&true)) {
                    continue;
                }
                let alpha = match &mask {
                    None => u8::MAX,
                    Some((layer, role)) => match layer.pixel((x, y), &mut self.meter)? {
                        None => 0,
                        Some([v, ..]) if *role == Role::Soft => v,
                        Some([v, ..]) => 255 - v,
                    },
                };
                let alpha = times(alpha, gs.fill_alpha);
                if alpha == 0 {
                    continue;
                }
                let (color, alpha) = match (&picture, &source) {
                    (Some(layer), _) => (layer.pixel((x, y), &mut self.meter)?, alpha),
                    (None, None) => (Some([r, g, b]), alpha),
                    (None, Some(source)) => match source.at(x, y, &mut self.meter)? {
                        None => (None, alpha),
                        Some([r, g, b, own]) => (Some([r, g, b]), times(own, alpha)),
                    },
                };
                let Some(color) = color else {
                    continue;
                };
                row.put(i, color, alpha, gs.blend);
            }
        }
        Ok(())
    }

    /// `dict[key]`, if there is one, resolved and charged.
    pub(super) fn entry(&mut self, dict: &Dict, key: &[u8]) -> Flow<Option<(Object, Held)>> {
        match dict.find(key) {
            None | Some(Object::Null) => Ok(None),
            Some(o) => self.resolve(o).map(Some),
        }
    }

    /// `n` numbers.
    fn array_of(&mut self, a: &[Object], n: usize) -> Flow<Vec<f64>> {
        if a.len() != n {
            return refuse("image");
        }
        a.iter().map(|o| self.number(o)).collect()
    }

    /// The samples that `layer` does not paint: a range of values for each component.
    fn set_color_key(&mut self, layer: &mut Layer, key: &[Object]) -> Flow<()> {
        let n = match &layer.colors {
            Colors::Table(_) => 1,
            Colors::Levels { levels, .. } => levels.len(),
        };
        let key = self.array_of(key, 2 * n)?;
        let mut ranges = Vec::new();
        for &[lo, hi] in key.as_chunks::<2>().0 {
            if lo < 0.0 || hi < lo || lo.fract() != 0.0 || hi.fract() != 0.0 {
                return refuse("image");
            }
            ranges.push((lo as u32, hi as u32));
        }
        layer.key = Some(ranges);
        layer.ink = false;
        Ok(())
    }

    /// The pixels of the unit square; `None` when the clip hides them all.
    fn place(&mut self, gs: &State) -> Flow<Option<Place>> {
        let [a, b, c, d, e, f] = gs.ctm.0;
        let corner = |x: f64, y: f64| device(&gs.ctm, x, y);
        let mut corners = [
            corner(0.0, 0.0)?,
            corner(1.0, 0.0)?,
            corner(1.0, 1.0)?,
            corner(0.0, 1.0)?,
        ];
        let (_, _, right, bottom) = gs.clip.bounds();
        let upright = b.abs() <= LEAN && c.abs() <= LEAN;
        let on_side = !upright && a.abs() <= LEAN && d.abs() <= LEAN;
        // From the middle of the edge where the samples start to that of the edge opposite. The
        // first row of samples is at the top of the square.
        let axes = if upright {
            let (x, y) = (e + c / 2.0, f + b / 2.0);
            Some((Axis::new(x, x + a, right), Axis::new(y + d, y, bottom)))
        } else if on_side {
            let (x, y) = (e + a / 2.0, f + d / 2.0);
            Some((Axis::new(x + c, x, right), Axis::new(y, y + b, bottom)))
        } else {
            None
        };
        if let Some((x, y)) = axes {
            let (x, y) = ([x.lo as f64, x.hi as f64], [y.lo as f64, y.hi as f64]);
            corners = [(0, 0), (1, 0), (1, 1), (0, 1)].map(|(i, j)| Point { x: x[i], y: y[j] });
        }
        let square = Subpath {
            pts: corners.to_vec(),
            closed: true,
        };
        let (meter, mem) = (&mut self.meter, &self.mem);
        let clip = gs.clip.intersect(&[square], false, meter, mem)?;
        if clip.is_empty() {
            return Ok(None);
        }
        Ok(Some(Place {
            ctm: gs.ctm,
            clip,
            axes,
            on_side,
        }))
    }

    /// The samples of an image of `w` by `h` that are on each pixel of `place`. With `whole` each
    /// is on one pixel only.
    fn grid(&mut self, place: &Place, (w, h): (usize, usize), whole: bool) -> Flow<Grid> {
        let Some((x, y)) = place.axes else {
            let (sx, sy) = (1.0 / w as f64, 1.0 / h as f64);
            let to_page = finite(Matrix([sx, 0.0, 0.0, -sy, 0.0, 1.0]).mul(&place.ctm))?;
            return Ok(Grid::Turned {
                to_page,
                from_page: inverse(&to_page)?,
                size: (w, h),
            });
        };
        let (x0, y0, x1, y1) = place.clip.bounds();
        let count = (x1 - x0) + (y1 - y0);
        self.meter.charge(count)?;
        let bytes = count.unsigned_abs() * size_of::<Span>() as u64;
        let held = self.mem.charge(bytes)?;
        let (across, down) = if place.on_side { (h, w) } else { (w, h) };
        Ok(Grid::Upright {
            origin: (x0, y0),
            columns: x.spans(across, (x0, x1), whole)?,
            rows: y.spans(down, (y0, y1), whole)?,
            on_side: place.on_side,
            whole: [x.whole, y.whole],
            _held: held,
        })
    }

    /// Reads and decodes the image `sd` as `role`.
    fn layer(
        &mut self,
        mut sd: StreamDict,
        role: Role,
        place: &Place,
        inline: bool,
    ) -> Flow<Layer> {
        let codec = sd.filter_pipeline.last().map(|f| f.name.clone());
        let codec = codec.as_deref();
        // A mask that is in the data of the image.
        if self.d.strict_int(&sd.dict, b"SMaskInData")?.unwrap_or(0) != 0 {
            return refuse("soft-mask");
        }
        // A mask has no mask.
        if role != Role::Picture {
            for key in [&b"SMask"[..], b"Mask"] {
                if self.entry(&sd.dict, key)?.is_some() {
                    return refuse("image");
                }
            }
        }
        if role == Role::Soft && self.entry(&sd.dict, b"Matte")?.is_some() {
            return refuse("matte");
        }
        let stencil = self.d.strict_bool(&sd.dict, b"ImageMask")?;
        if stencil.unwrap_or(false) != (role == Role::Stencil) {
            return refuse("image");
        }

        let width = self.d.strict_int(&sd.dict, b"Width")?;
        let height = self.d.strict_int(&sd.dict, b"Height")?;
        let (Some(width @ 1..), Some(height @ 1..)) = (width, height) else {
            return refuse("image");
        };
        let pixels = width.saturating_mul(height);
        check("image-pixels", pixels, self.lim.image_pixels())?;
        let (Ok(w), Ok(h)) = (usize::try_from(width), usize::try_from(height)) else {
            return refuse("image-pixels");
        };
        if codec == Some(JPX) {
            if inline {
                return refuse("jpx");
            }
            return self.jpx(sd, role, place, (w, h));
        }

        let declared = self.d.strict_int(&sd.dict, b"BitsPerComponent")?;
        let bits = match codec {
            Some(DCT) if role == Role::Stencil => return refuse("image"),
            Some(DCT) => declared.unwrap_or(8),
            Some(CCITT_FAX | JBIG2) => declared.unwrap_or(1),
            _ if role == Role::Stencil => declared.unwrap_or(1),
            _ => declared.unwrap_or(0),
        };
        let valid: &[i64] = match codec {
            Some(DCT) => &[8],
            Some(CCITT_FAX | JBIG2) => &[1],
            _ if role == Role::Stencil => &[1],
            _ => &[1, 2, 4, 8, 16],
        };
        if !valid.contains(&bits) {
            return refuse("image");
        }
        let bits = bits as usize;

        let space = match sd.dict.find(b"ColorSpace") {
            _ if role == Role::Stencil => Space::Gray,
            None | Some(Object::Null) => return refuse("image"),
            Some(o) => self.space(o)?,
        };
        if matches!(space, Space::Indexed(_)) && bits == 16 {
            return refuse("image");
        }
        if role == Role::Soft && !matches!(space, Space::Gray) {
            return refuse("color-space");
        }
        let n = space.components();
        let decode = match self.entry(&sd.dict, b"Decode")? {
            None => None,
            Some((Object::Array(a), _held)) => Some(self.array_of(&a, 2 * n)?),
            Some(_) => return refuse("image"),
        };
        let spot = space.is_spot();
        let colors = self.colors(space, decode.as_deref(), bits)?;
        let ink = role != Role::Soft && bits == 1 && is_black_and_white(&colors);
        // One that paints everywhere or nowhere has a damaged /Decode.
        if role == Role::Stencil && !ink {
            return refuse("image");
        }

        let samples = self.samples(&mut sd, (w, h, n), bits, inline)?;
        let grid = self.grid(place, (w, h), ink)?;
        Ok(Layer {
            samples,
            colors,
            ink,
            spot,
            key: None,
            grid,
        })
    }

    /// The colours of samples of `bits` bits in `space`.
    fn colors(&mut self, space: Space, decode: Option<&[f64]>, bits: usize) -> Flow<Colors> {
        let (n, max) = (space.components(), max_index(bits));
        // What the value `v` of component `c` stands for (ISO 32000-1 8.9.5.2).
        let level = |c: usize, v: usize| {
            let (lo, hi) = match (decode, &space) {
                (Some(d), _) => (d[2 * c], d[2 * c + 1]),
                (None, Space::Indexed(_)) => (0.0, max as f64),
                (None, space) => space.bounds(c),
            };
            lo + v as f64 * (hi - lo) / max as f64
        };
        if n == 1 {
            let color = |v| space.color(&[level(0, v)], &mut self.meter);
            let table: Flow<Vec<[u8; 3]>> = (0..=max).map(color).collect();
            return Ok(Colors::Table(table?));
        }
        let bytes = n * (max + 1) * size_of::<f64>();
        let held = self.mem.charge(bytes as u64)?;
        let levels = |c| (0..=max).map(|v| level(c, v)).collect();
        let levels = (0..n).map(levels).collect();
        Ok(Colors::Levels {
            space,
            levels,
            _held: held,
        })
    }

    /// The data of `sd`, of at most `cap` bytes, and its codec if it has one. It is refused for
    /// `what` when it is damaged.
    pub(super) fn data(
        &mut self,
        sd: &mut StreamDict,
        cap: i64,
        what: &'static str,
    ) -> Flow<(Bytes, Option<PdfFilter>)> {
        let meter = &mut self.meter;
        let cancel = meter.cancel;
        let mut charge = |n: usize| meter.charge(n as i64);
        let got = self.d.strict_image_data(sd, cap, &mut charge, cancel);
        got.map_err(|e| Stop::of(e, what))
    }

    /// Decodes the samples of an image of `w` by `h` with `n` components.
    fn samples(
        &mut self,
        sd: &mut StreamDict,
        (w, h, n): (usize, usize, usize),
        bits: usize,
        inline: bool,
    ) -> Flow<Samples> {
        let row = w.checked_mul(n * bits).map(|b| b.div_ceil(8));
        let size = row.and_then(|r| r.checked_mul(h));
        // A predictor puts a byte before each row.
        let cap = size
            .and_then(|s| s.checked_add(h)?.checked_add(TRAILING_BYTES))
            .and_then(|c| i64::try_from(c).ok());
        let (Some(row), Some(size), Some(cap)) = (row, size, cap) else {
            return refuse("image-pixels");
        };
        self.meter.charge(size as i64)?;
        let plain = sd.filter_pipeline.is_empty();
        let (data, codec) = self.data(sd, cap, "image-data")?;
        // As for the filtered data of an inline image.
        if inline && plain && data.len() > size {
            let (_, rest) = data.split_at(size);
            if !rest.iter().all(is_space) {
                return refuse("image-data");
            }
        }
        let samples = match codec {
            None => Samples {
                bits,
                step: n,
                stride: row,
                inverted: false,
                data,
            },
            Some(f) => {
                let parms = f.decode_parms.unwrap_or_default();
                match f.name.as_slice() {
                    DCT => self.dct(&parms, &data, (w, h, n))?,
                    _ if n != 1 => return refuse("image"),
                    CCITT_FAX => self.ccitt(&parms, &data, (w, h), row)?,
                    JBIG2 => self.jbig2(&parms, &data, (w, h))?,
                    _ => return refuse("image"),
                }
            }
        };
        let last = (w * samples.step * bits).div_ceil(8);
        if samples.data.len() < samples.stride.saturating_mul(h - 1).saturating_add(last) {
            return refuse("image-data");
        }
        Ok(samples)
    }

    fn dct(
        &mut self,
        parms: &Dict,
        data: &[u8],
        (w, h, n): (usize, usize, usize),
    ) -> Flow<Samples> {
        let Some(frame) = dct::parse(data) else {
            return refuse("image-data");
        };
        if !frame.variant().is_empty() {
            return refuse("dct");
        }
        if (frame.w, frame.h, frame.n) != (w, h, n) {
            return refuse("image-data");
        }
        // The decoders follow the default of the filter (ISO 32000-1 table 13).
        let transform = self.d.strict_int(parms, b"ColorTransform")?;
        if n > 1 && transform.is_some_and(|t| t != i64::from(n == 3)) {
            return refuse("dct");
        }
        // Neither decoder reports a component without a scan: it comes out gray or without ink.
        let (scanned, restarts) = dct::coverage(data);
        if !scanned {
            return refuse("image-data");
        }
        // ponytail: the decoder of four components passes over damage up to the next restart
        // marker in silence, so none with restarts is drawn. A strict flag in pdf-rs lifts this.
        if n == 4 && restarts {
            return refuse("dct");
        }
        let passes = (n + dct::count_sos(data)) as i64;
        let pixels = (w * h) as i64;
        self.meter.charge(pixels.saturating_mul(passes))?;

        let cancel = self.meter.cancel;
        let damaged = |e: Error| Stop::of(e, "image-data");
        if n == 4 {
            let got = gojpeg::decode(data, &self.mem, cancel);
            let got = got.map_err(|e| damaged(e.into()))?;
            let GoImage::Cmyk(image) = got.image else {
                return refuse("dct");
            };
            return Ok(Samples {
                bits: 8,
                step: 4,
                stride: image.stride,
                // Go takes the inks of every CMYK JPEG as inverted, and turns them.
                inverted: true,
                data: Bytes::new(image.pix, 0, Some(got.held)),
            });
        }
        let need = frame.need().max(0).unsigned_abs();
        let mut held = self.mem.charge(need)?;
        let lim = Limits {
            max_alloc: need.max(1),
            ..self.lim
        };
        let got = decode_dct(data, &frame, lim.image_pixels(), need, &lim, cancel);
        let (step, stride, pix) = match got.map_err(damaged)? {
            Image::Gray(i) if n == 1 => (1, i.stride, i.pix),
            Image::Rgba(i) if n == 3 => (4, i.stride, i.pix),
            _ => return refuse("dct"),
        };
        held.shrink_to(pix.len() as u64);
        Ok(Samples {
            bits: 8,
            step,
            stride,
            inverted: false,
            data: Bytes::new(pix, 0, Some(held)),
        })
    }

    fn ccitt(
        &mut self,
        parms: &Dict,
        data: &[u8],
        (w, h): (usize, usize),
        row: usize,
    ) -> Flow<Samples> {
        let k = self.d.strict_int(parms, b"K")?.unwrap_or(0);
        if k > 0 {
            return refuse("ccitt-mixed");
        }
        let columns = self.d.strict_int(parms, b"Columns")?.unwrap_or(1728);
        // The rows must be as the image dictionary has them, up to the padding.
        if columns < w as i64 || columns.unsigned_abs().div_ceil(8) != row as u64 {
            return refuse("image-data");
        }
        let black_is_1 = self.d.strict_bool(parms, b"BlackIs1")?;
        let align = self.d.strict_bool(parms, b"EncodedByteAlign")?;
        let mut p = Parms::new();
        let entries: [(&[u8], i64); 5] = [
            (b"K", k),
            (b"Columns", columns),
            (b"Rows", h as i64),
            (b"BlackIs1", i64::from(black_is_1.unwrap_or(false))),
            (b"EncodedByteAlign", i64::from(align.unwrap_or(false))),
        ];
        for (key, v) in entries {
            p.insert(key.to_vec(), v);
        }
        self.meter.charge((w * h) as i64)?;
        let filter = new_filter(CCITT_FAX, p, Some((row * h) as i64))?;
        let got = filter.decode(data, &self.mem, self.meter.cancel);
        let got = got.map_err(|e| Stop::of(e.into(), "image-data"))?;
        Ok(Samples {
            bits: 1,
            step: 1,
            stride: row,
            inverted: false,
            data: got.into_bytes(),
        })
    }

    fn jbig2(&mut self, parms: &Dict, data: &[u8], page: (usize, usize)) -> Flow<Samples> {
        let globals = match self.entry(parms, b"JBIG2Globals")? {
            None => Bytes::new(Vec::new(), 0, None),
            Some((Object::Stream(mut sd), _held)) => {
                let cap = self.lim.stream_bytes();
                match self.data(&mut sd, cap, "image-data")? {
                    (data, None) => data,
                    _ => return refuse("image-data"),
                }
            }
            Some(_) => return refuse("image-data"),
        };
        let failed = |e: Error| match e {
            Error::UnsupportedJbig2Feature(_) => Stop::Refuse("jbig2"),
            e => Stop::of(e, "image-data"),
        };
        // The decoder checks each buffer by itself, so all that it holds is charged here: first
        // the segments put together, then what their headers say.
        let lim = Limits {
            max_alloc: self.mem.left().max(1),
            ..self.lim
        };
        let mut held = self.mem.charge((globals.len() + data.len()) as u64)?;
        let plan = segment_decode::strict_plan(&globals, data, &lim);
        let plan = plan.map_err(failed)?;
        if plan.page != page {
            return refuse("image-data");
        }
        held.grow_by(plan.bytes)?;
        let pixels = (page.0 * page.1) as i64;
        let segments = plan.segments.saturating_mul(JBIG2_SEGMENT_WORK);
        let fixed = segments.saturating_add(plan.exports);
        self.meter
            .charge(pixels.saturating_mul(4).saturating_add(fixed))?;
        // The decoder stops at what is left, and what it did is charged after.
        let left = self.meter.max - self.meter.used;
        let cancel = self.meter.cancel;
        let got = segment_decode::strict_decode(&globals, data, &lim, left, cancel);
        let (got, work) = got.map_err(failed)?;
        self.meter.charge(work)?;
        held.shrink_to(got.pix.len() as u64);
        Ok(Samples {
            bits: 1,
            step: 1,
            stride: got.stride,
            // A set bit is black.
            inverted: true,
            data: Bytes::new(got.pix, 0, Some(held)),
        })
    }
}

fn is_black_and_white(colors: &Colors) -> bool {
    const BLACK: [u8; 3] = [0; 3];
    const WHITE: [u8; 3] = [255; 3];
    let Colors::Table(t) = colors else {
        return false;
    };
    matches!(t.as_slice(), [BLACK, WHITE] | [WHITE, BLACK])
}

pub(super) fn is_space(b: &u8) -> bool {
    matches!(b, 0 | b'\t' | b'\n' | 0x0c | b'\r' | b' ')
}

/// The next token of an inline image dictionary.
fn inline_token<'t>(lexer: &mut Lexer<'t>) -> Flow<Option<Token<'t>>> {
    lexer.next_token().map_err(|e| Stop::of(e, "image"))
}

/// The object that starts with `tok`.
fn inline_object(lexer: &mut Lexer<'_>, tok: Token<'_>, depth: usize) -> Flow<Object> {
    Ok(match tok.kind {
        Kind::Number if tok.damaged => return refuse("image"),
        Kind::Number if tok.num.fract() == 0.0 => Object::Integer(tok.num as i64),
        Kind::Number => Object::Float(tok.num),
        Kind::Name => Object::Name(tok.text.into_owned()),
        Kind::String => Object::Hex(hex_encode(&tok.text)),
        Kind::Keyword => match tok.text.as_ref() {
            b"true" => Object::Bool(true),
            b"false" => Object::Bool(false),
            b"null" => Object::Null,
            _ => return refuse("image"),
        },
        Kind::ArrayOpen if depth > 0 => {
            let mut a = Vec::new();
            loop {
                match inline_token(lexer)? {
                    None => return refuse("image"),
                    Some(t) if t.kind == Kind::ArrayClose => break,
                    Some(t) => a.push(inline_object(lexer, t, depth - 1)?),
                }
            }
            Object::Array(a)
        }
        Kind::DictOpen if depth > 0 => {
            let mut d = Dict::default();
            loop {
                let key = inline_token(lexer)?;
                if key.as_ref().is_some_and(|k| k.kind == Kind::DictClose) {
                    break;
                }
                let (Some(key), Some(value)) = (key, inline_token(lexer)?) else {
                    return refuse("image");
                };
                if key.kind != Kind::Name {
                    return refuse("image");
                }
                d.set(&key.text, inline_object(lexer, value, depth - 1)?);
            }
            Object::Dict(d)
        }
        _ => return refuse("image"),
    })
}

/// The full name of a key of an inline image dictionary (ISO 32000-1 table 93).
fn inline_key(name: &[u8]) -> &[u8] {
    match name {
        b"BPC" => b"BitsPerComponent",
        b"CS" => b"ColorSpace",
        b"D" => b"Decode",
        b"DP" => b"DecodeParms",
        b"F" => b"Filter",
        b"H" => b"Height",
        b"IM" => b"ImageMask",
        b"W" => b"Width",
        _ => name,
    }
}

/// The full name of an abbreviated colour space (table 94).
fn inline_space(name: &[u8]) -> Option<&'static [u8]> {
    match name {
        b"G" => Some(b"DeviceGray"),
        b"RGB" => Some(b"DeviceRGB"),
        b"CMYK" => Some(b"DeviceCMYK"),
        b"I" => Some(b"Indexed"),
        _ => None,
    }
}

/// The full name of a filter (table 94).
fn inline_filter(name: &[u8]) -> &[u8] {
    match name {
        b"AHx" => ASCII_HEX,
        b"A85" => ASCII85,
        b"LZW" => LZW,
        b"Fl" => FLATE,
        b"RL" => RUN_LENGTH,
        b"CCF" => CCITT_FAX,
        b"DCT" => DCT,
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`Layer::table_pixel`] gives what the general path does, for the same work. A colour key
    /// of an empty range leaves nothing out and takes the general path.
    #[test]
    fn table_pixel_matches_the_general_path() {
        let cancel = AtomicBool::new(false);
        let mem = Limits::default().mem();
        let meter = || Meter {
            used: 0,
            max: i64::MAX,
            cancel: &cancel,
        };
        let table: Vec<[u8; 3]> = (0..=255).map(|v| [v, 255 - v, v / 3]).collect();
        let data: Vec<u8> = (0..64 * 64 * 4).map(|i| (i * 37 % 251) as u8).collect();
        let shown = (0, 17);
        // Fewer, as many, and more samples than pixels, from either end, upright and on a side.
        for n in [5, 17, 23, 34, 64] {
            for (from, to) in [(0.0, 17.0), (17.0, 0.0), (0.3, 16.6)] {
                for on_side in [false, true] {
                    let axis = Axis::new(from, to, 17);
                    let spans = || axis.spans(n, shown, false).ok().unwrap_or_default();
                    let mut layer = Layer {
                        samples: Samples {
                            bits: 8,
                            step: 4,
                            stride: 256,
                            inverted: false,
                            data: Bytes::new(data.clone(), 0, None),
                        },
                        colors: Colors::Table(table.clone()),
                        ink: false,
                        spot: false,
                        key: None,
                        grid: Grid::Upright {
                            origin: (0, 0),
                            columns: spans(),
                            rows: spans(),
                            on_side,
                            whole: [axis.whole; 2],
                            _held: mem.hold(),
                        },
                    };
                    let all = |layer: &Layer| {
                        let mut meter = meter();
                        let pixels: Vec<_> = (0..18)
                            .flat_map(|y| (0..18).map(move |x| (x, y)))
                            .map(|at| layer.pixel(at, &mut meter).ok())
                            .collect();
                        (pixels, meter.used)
                    };
                    let fast = all(&layer);
                    layer.key = Some(vec![(1, 0)]);
                    assert_eq!(fast, all(&layer), "{n} {from} {to} {on_side}");
                }
            }
        }
    }
}
