//! Transparency groups and soft masks (ISO 32000-1 11.4 and 11.5).
//!
//! A group is drawn on a canvas of its own, which is then painted as one object. One that is not
//! isolated, and is itself opaque in the Normal blend mode without a soft mask, needs none: it is
//! the same as its elements painted one by one.
//!
//! The page is a group too, isolated and over white paper (11.4.7). So where nothing is painted
//! yet there is nothing to blend with, and a paint has its own colour in every mode.
//!
//! How a soft mask is read (`Raster::mask_entry`) is ported from hayro-interpret (see NOTICE), and
//! refuses what that leaves out.
//!
//! The luminosity of a mask is taken from the sRGB pixels also for a CalGray or CalRGB mask group,
//! which 11.5.3 would compute from Y. This is deliberate: it matches common renderers.

use super::blend::{Blend, both, lum, mix, times, unmix};
use super::*;
use crate::image::{Gray, Rect};

/// White paper, with nothing painted on it.
pub(super) const NOTHING: [u8; 4] = [255, 255, 255, 0];

/// The colour of [`NOTHING`].
pub(super) const PAPER: [u8; 3] = [255; 3];

/// What paints go onto: the page, a transparency group or the group of a soft mask.
pub(super) struct Canvas {
    /// The colour of each pixel over all that is below it, down to the paper, and the alpha of
    /// what was painted on this canvas.
    pub(super) image: Rgba,
    /// The alpha of what is below each pixel, without the paper; `None` for an isolated group.
    below: Option<Vec<u8>>,
    /// The number of the last paint that marked each pixel, among those that are not plain: such a
    /// paint marks a pixel once. Empty until the first of them.
    stamps: Vec<u32>,
    held: Held,
}

impl Canvas {
    /// A canvas of the pixels `bounds` (as [`Clip::bounds`]), each of them `pixel` at first.
    pub(super) fn new(
        bounds: (i64, i64, i64, i64),
        pixel: [u8; 4],
        lim: &Limits,
        mem: &Mem,
    ) -> Flow<Canvas> {
        let (x0, y0, x1, y1) = bounds;
        let area = (x1 - x0).saturating_mul(y1 - y0).unsigned_abs();
        let held = mem.charge(area.saturating_mul(4))?;
        let mut image = Rgba::new(Rect::new(x0, y0, x1, y1), lim)?;
        let (pixels, _) = image.pix.as_chunks_mut::<4>();
        pixels.fill(pixel);
        Ok(Canvas {
            image,
            below: None,
            stamps: Vec::new(),
            held,
        })
    }

    /// Makes the map of marked pixels, unless there is one.
    pub(super) fn track(&mut self, meter: &mut Meter<'_>) -> Flow<()> {
        if self.stamps.is_empty() {
            let size = self.image.pix.len() / 4;
            // Clearing is far cheaper than painting.
            meter.charge(size as i64 / 8 + 1)?;
            self.held.grow_by((size as u64).saturating_mul(4))?;
            self.stamps.try_reserve_exact(size)?;
            self.stamps.resize(size, 0);
        }
        Ok(())
    }

    /// The pixels `x0..x1` of row `y`, which are inside, to be painted through `mask`.
    pub(super) fn row<'c>(
        &'c mut self,
        y: i64,
        x0: i64,
        x1: i64,
        mask: Option<&'c SoftMask>,
    ) -> Option<Row<'c>> {
        let start = self.image.pix_offset(x0, y)? / 4;
        let cells = start..start + usize::try_from(x1 - x0).ok()?;
        let (pixels, _) = self.image.pix.as_chunks_mut::<4>();
        let below = self.below.as_deref();
        Some(Row {
            pixels: pixels.get_mut(cells.clone())?,
            below: below.and_then(|b| b.get(cells.clone())),
            stamps: self.stamps.get_mut(cells).unwrap_or_default(),
            mask: mask.map(|m| m.row(y, x0, x1)),
        })
    }
}

/// A run of pixels of a [`Canvas`].
pub(super) struct Row<'c> {
    pub(super) pixels: &'c mut [[u8; 4]],
    pub(super) stamps: &'c mut [u32],
    below: Option<&'c [u8]>,
    mask: Option<&'c [u8]>,
}

impl Row<'_> {
    /// The alpha of all that is at pixel `i`, without the paper.
    fn alpha(&self, i: usize) -> u8 {
        let below = self.below.and_then(|b| b.get(i));
        let own = self.pixels.get(i).map_or(0, |p| p[3]);
        both(below.copied().unwrap_or(0), own)
    }

    /// Paints `color` on pixel `i` at `alpha` and the soft mask (ISO 32000-1 11.3.6).
    pub(super) fn put(&mut self, i: usize, color: [u8; 3], alpha: u8, blend: Blend) {
        // An opaque paint hides what was there.
        if self.mask.is_none() && alpha == u8::MAX && blend == Blend::Normal {
            if let Some(p) = self.pixels.get_mut(i) {
                let [r, g, b] = color;
                *p = [r, g, b, u8::MAX];
            }
            return;
        }
        let alpha = match self.mask {
            None => alpha,
            Some(mask) => times(alpha, mask.get(i).copied().unwrap_or(0)),
        };
        let behind = self.alpha(i);
        let Some(p) = self.pixels.get_mut(i) else {
            return;
        };
        let mut color = color;
        // Where there is nothing behind, there is nothing to blend with.
        if blend != Blend::Normal && behind != 0 {
            let [r, g, b, _] = *p;
            let backdrop = unmix([r, g, b], PAPER, behind);
            let blended = blend.apply(backdrop, color);
            mix(&mut color, blended, behind);
        }
        let [rgb @ .., own] = p;
        mix(rgb, color, alpha);
        *own = both(*own, alpha);
    }
}

/// The soft mask of the graphics state: the alpha of each pixel in the clip that was in force when
/// it was set. That clip only gets smaller while the mask is in force.
pub(super) struct SoftMask {
    values: Gray,
    _held: Held,
}

impl SoftMask {
    fn row(&self, y: i64, x0: i64, x1: i64) -> &[u8] {
        let start = self.values.pix_offset(x0, y);
        let len = usize::try_from(x1 - x0).unwrap_or(0);
        let row = start.and_then(|at| self.values.pix.get(at..at + len));
        row.unwrap_or(&[])
    }
}

impl Raster<'_> {
    /// A canvas for what `clip`, which is not empty, shows.
    pub(super) fn new_canvas(&mut self, clip: &Clip, pixel: [u8; 4]) -> Flow<Canvas> {
        let bounds = clip.bounds();
        let (x0, y0, x1, y1) = bounds;
        // Clearing is far cheaper than painting.
        self.meter.charge((x1 - x0) * (y1 - y0) / 8 + 1)?;
        Canvas::new(bounds, pixel, &self.lim, &self.mem)
    }

    /// Starts a group in `clip`, which is not empty, and returns the canvas it is to go on.
    pub(super) fn begin_group(&mut self, clip: &Clip, isolated: bool) -> Flow<Canvas> {
        let mut group = self.new_canvas(clip, NOTHING)?;
        if !isolated {
            // Its elements are painted over what is there, which is taken out again at the end.
            let (x0, y0, x1, y1) = clip.bounds();
            let area = group.image.pix.len() / 4;
            group.held.grow_by(area as u64)?;
            let mut below = Vec::new();
            below.try_reserve_exact(area)?;
            for y in y0..y1 {
                self.meter.charge(x1 - x0)?;
                let from = self.canvas.row(y, x0, x1, None);
                let to = group.row(y, x0, x1, None);
                let (Some(from), Some(to)) = (from, to) else {
                    return refuse("coordinate");
                };
                for (i, new) in to.pixels.iter_mut().enumerate() {
                    if let Some(&[r, g, b, _]) = from.pixels.get(i) {
                        *new = [r, g, b, 0];
                    }
                    below.push(from.alpha(i));
                }
            }
            group.below = Some(below);
        }
        Ok(std::mem::replace(&mut self.canvas, group))
    }

    /// Paints the group that the canvas holds onto `under`, which is the canvas again, with the
    /// parameters of `gs` for a fill.
    pub(super) fn end_group(&mut self, under: Canvas, gs: &State) -> Flow<()> {
        let mut group = std::mem::replace(&mut self.canvas, under);
        let isolated = group.below.is_none();
        let Rect { x0, y0, x1, y1 } = group.image.rect;
        for y in y0..y1 {
            self.meter.charge(x1 - x0)?;
            let from = group.row(y, x0, x1, None);
            let to = self.canvas.row(y, x0, x1, gs.mask.as_deref());
            let (Some(from), Some(mut to)) = (from, to) else {
                return refuse("coordinate");
            };
            for (i, &[r, g, b, alpha]) in from.pixels.iter().enumerate() {
                // Nothing of the group is here.
                if alpha == 0 {
                    continue;
                }
                let below = match to.pixels.get(i) {
                    Some(&[r, g, b, _]) if !isolated => [r, g, b],
                    _ => PAPER,
                };
                // The colour of the group without what is below it (ISO 32000-1 11.4.8).
                let color = unmix([r, g, b], below, alpha);
                to.put(i, color, times(alpha, gs.fill_alpha), gs.blend);
            }
        }
        Ok(())
    }

    /// Applies `/SMask` of a graphics state parameter dictionary (ISO 32000-1 11.6.5.2). The mask
    /// is drawn at once, where the clip leaves something to be seen.
    // ponytail: each `gs` draws the mask anew. A cache by object, matrix and clip would help a
    // page that sets one large mask many times.
    pub(super) fn mask_entry(
        &mut self,
        dict: &Dict,
        gs: &mut State,
        scope: i64,
        depth: i64,
    ) -> Flow<()> {
        const WHAT: &str = "soft-mask";
        let Some((entry, _held)) = self.entry(dict, b"SMask")? else {
            return Ok(());
        };
        let mask = match entry {
            Object::Name(n) if n == b"None" => {
                gs.mask = None;
                return Ok(());
            }
            Object::Dict(mask) => mask,
            _ => return refuse(WHAT),
        };
        let kind = self.d.strict_name(&mask, b"S")?;
        let luminosity = match kind.as_deref() {
            Some(b"Luminosity") => true,
            Some(b"Alpha") => false,
            _ => return refuse(WHAT),
        };
        let Some(raw) = mask.find(b"G") else {
            return refuse(WHAT);
        };
        let (Object::Stream(form), _form_held) = self.resolve(raw)? else {
            return refuse(WHAT);
        };
        self.only_names(&form.dict, b"Subtype", &[b"Form"], WHAT)?;
        // What a mask hides when its own layer is off is not settled.
        if !self.in_view(&form.dict)? {
            return refuse("optional-content");
        }
        let mut pixel = NOTHING;
        if luminosity {
            let [r, g, b] = self.mask_backdrop(&mask, &form.dict)?;
            pixel = [r, g, b, u8::MAX];
        }
        let transfer = self.mask_transfer(&mask)?;
        // Not visible: the clip hides all that the mask is for.
        if gs.clip.is_empty() {
            gs.mask = None;
            return Ok(());
        }

        let canvas = self.new_canvas(&gs.clip, pixel)?;
        let page = std::mem::replace(&mut self.canvas, canvas);
        let mut inner = gs.clone();
        inner.start_group();
        inner.knockout = false;
        inner.cell = false;
        inner.uncolored = None;
        let id = self.d.identify(raw);
        self.form(&form, id, &inner, scope, depth)?;
        let canvas = std::mem::replace(&mut self.canvas, page);

        let bounds = canvas.image.rect;
        let width = usize::try_from(bounds.dx()).unwrap_or(0).max(1);
        let area = canvas.image.pix.len() as u64 / 4;
        let held = self.mem.charge(area)?;
        let mut values = Gray::new(bounds, &self.lim)?;
        let (pixels, _) = canvas.image.pix.as_chunks::<4>();
        let rows = values.pix.chunks_mut(width);
        for (to, from) in rows.zip(pixels.chunks(width)) {
            self.meter.charge(bounds.dx())?;
            for (v, &[r, g, b, alpha]) in to.iter_mut().zip(from) {
                let value = if luminosity {
                    lum([r, g, b].map(f64::from)).round() as u8
                } else {
                    alpha
                };
                *v = transfer[usize::from(value)];
            }
        }
        gs.mask = Some(Rc::new(SoftMask {
            values,
            _held: held,
        }));
        Ok(())
    }

    /// `/BC` of a luminosity mask: a colour in the space of its group `form`, black when absent.
    fn mask_backdrop(&mut self, mask: &Dict, form: &Dict) -> Flow<[u8; 3]> {
        let mut held = self.mem.hold();
        let Some(color) = self.list(mask, b"BC", &mut held)? else {
            return Ok([0; 3]);
        };
        let Some((Object::Dict(group), _group_held)) = self.entry(form, b"Group")? else {
            return refuse("soft-mask");
        };
        let Some(space) = group.find(b"CS") else {
            return refuse("soft-mask");
        };
        let space = self.space(space)?;
        if color.len() != space.components() {
            return refuse("soft-mask");
        }
        space.color(&color, &mut self.meter)
    }

    /// What `/TR` of a mask makes of each value.
    fn mask_transfer(&mut self, mask: &Dict) -> Flow<[u8; 256]> {
        let mut table = std::array::from_fn(|v| v as u8);
        let Some(raw) = mask.find(b"TR").filter(|o| !o.is_null()) else {
            return Ok(table);
        };
        if let (Object::Name(n), _held) = self.resolve(raw)? {
            if n == b"Identity" {
                return Ok(table);
            }
            return refuse("soft-mask");
        }
        let function = self.function(raw)?;
        if (function.inputs(), function.outputs()) != (1, 1) {
            return refuse("function");
        }
        for v in &mut table {
            let mut out = [0.0];
            function.eval(&[f64::from(*v) / 255.0], &mut out, &mut self.meter)?;
            *v = (out[0].clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        Ok(table)
    }
}
