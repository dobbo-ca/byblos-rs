//! JPX images (ISO 32000-1 7.4.9), decoded by jp2k-rs.
//!
//! The boxes of a JP2 file (ISO/IEC 15444-1 Annex I) are read here and jp2k-rs gets the codestream
//! alone, because a `/ColorSpace` of the image dictionary overrides the `colr` box, while jp2k-rs
//! refuses a file whose `colr` it cannot convert. What the other boxes say is kept: `cdef` picks
//! and orders the colour components, so that no opacity is taken for a colour nor the reverse, and
//! a palette is refused.

use super::*;
use crate::pdfbuild::JP2_SIGNATURE;

/// What is read of the data of a JPX image.
struct Jpx<'a> {
    codestream: &'a [u8],
    /// It is a JP2 file, not a bare codestream.
    boxed: bool,
    /// The first `colr` box.
    colr: Option<&'a [u8]>,
    /// The first `cdef` box.
    cdef: Option<&'a [u8]>,
    /// It has a `pclr` or `cmap` box.
    palette: bool,
}

/// Takes the box in front of `data`: its type and its contents.
fn take_box<'a>(data: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let all = *data;
    let kind = all.get(4..8)?;
    let (head, size) = match u32::from_be_bytes(*all.first_chunk()?) {
        0 => (8, all.len()),
        1 => {
            let size = u64::from_be_bytes(*all.get(8..)?.first_chunk()?);
            (16, usize::try_from(size).ok()?)
        }
        n => (8, n as usize),
    };
    let body = all.get(head..size)?;
    *data = all.get(size..)?;
    Some((kind, body))
}

impl<'a> Jpx<'a> {
    /// `None` when `data` is damaged or something else. The codestream is looked at by
    /// [`Jpx::size`] and the decoder.
    fn read(mut data: &'a [u8]) -> Option<Jpx<'a>> {
        let mut file = Jpx {
            codestream: data,
            boxed: data.starts_with(&JP2_SIGNATURE),
            colr: None,
            cdef: None,
            palette: false,
        };
        while file.boxed {
            let (kind, mut body) = take_box(&mut data)?;
            match kind {
                b"jp2h" => {
                    while !body.is_empty() {
                        let (kind, body) = take_box(&mut body)?;
                        match kind {
                            b"colr" => file.colr = file.colr.or(Some(body)),
                            b"cdef" => file.cdef = file.cdef.or(Some(body)),
                            b"pclr" | b"cmap" => file.palette = true,
                            _ => {}
                        }
                    }
                }
                b"jp2c" => {
                    file.codestream = body;
                    break;
                }
                _ => {}
            }
        }
        // The decoder makes do with a codestream that is cut off.
        let end = file.codestream.iter().rposition(|b| !is_space(b))?;
        let whole = file.codestream.get(..=end)?.ends_with(&[0xff, 0xd9]);
        whole.then_some(file)
    }

    /// The width, the height and the components of the SIZ marker segment, the first (A.5.1).
    /// Each component has the byte of its depth and sign, and its two steps between samples.
    fn size(&self) -> Option<(usize, usize, &'a [[u8; 3]])> {
        let siz = self.codestream.strip_prefix(&[0xff, 0x4f, 0xff, 0x51])?;
        let at = |i: usize| Some(u32::from_be_bytes(*siz.get(i..)?.first_chunk()?) as usize);
        let (w, h) = (at(4)?.checked_sub(at(12)?)?, at(8)?.checked_sub(at(16)?)?);
        let n = usize::from(u16::from_be_bytes(*siz.get(36..)?.first_chunk()?));
        let (components, _) = siz.get(38..)?.as_chunks::<3>();
        Some((w, h, components.get(..n)?))
    }

    /// The component of each colour, of `n` components. The opacity is left out: it only counts
    /// with `/SMaskInData`. `None` when the roles are damaged, or not those of colours and opacity.
    fn colors(&self, n: usize) -> Option<Vec<usize>> {
        let Some(cdef) = self.cdef else {
            return Some((0..n).collect());
        };
        let (count, entries) = cdef.split_first_chunk::<2>()?;
        let (entries, rest) = entries.as_chunks::<6>();
        if entries.len() != n || usize::from(u16::from_be_bytes(*count)) != n || !rest.is_empty() {
            return None;
        }
        let mut seen = vec![false; n];
        let mut colors = Vec::new();
        for &[c0, c1, t0, t1, a0, a1] in entries {
            let component = usize::from(u16::from_be_bytes([c0, c1]));
            if std::mem::replace(seen.get_mut(component)?, true) {
                return None;
            }
            match u16::from_be_bytes([t0, t1]) {
                0 => colors.push((usize::from(u16::from_be_bytes([a0, a1])), component)),
                1 => {}
                // Colours that are multiplied by the opacity, or a role that is not told.
                _ => return None,
            }
        }
        colors.sort_unstable();
        let mut numbers = colors.iter().map(|c| c.0);
        if !(1..=colors.len()).all(|i| numbers.next() == Some(i)) {
            return None;
        }
        Some(colors.into_iter().map(|c| c.1).collect())
    }

    /// The colour space that the file names, for an image dictionary without one. An ICC profile
    /// is taken for a device space, as everywhere. A bare codestream only has its components.
    fn space(&self, n: usize) -> Flow<Space> {
        Ok(match (self.colr, n) {
            (None, 1) if !self.boxed => Space::Gray,
            (None, 3) if !self.boxed => Space::Rgb,
            (Some([1, _, _, 0, 0, 0, 16, ..]), _) => Space::Rgb,
            (Some([1, _, _, 0, 0, 0, 17, ..]), _) => Space::Gray,
            (Some([1, _, _, 0, 0, 0, 12, ..]), _) => Space::Cmyk,
            (Some([2, _, _, profile @ ..]), _) => match profile.get(16..20) {
                Some(b"GRAY") => Space::Gray,
                Some(b"RGB ") => Space::Rgb,
                Some(b"CMYK") => Space::CmykProfile,
                _ => return refuse("color-space"),
            },
            _ => return refuse("color-space"),
        })
    }
}

/// The value `v` of `depth` bits, 1 to 16, in `bits` bits.
fn widen(v: u16, depth: u32, bits: usize) -> u16 {
    let (from, to) = ((1u32 << depth) - 1, (1u32 << bits) - 1);
    ((u32::from(v).min(from) * to + from / 2) / from) as u16
}

/// `left` is the memory that the decoder was given.
fn stopped(e: jp2k::Error, left: u64) -> Stop {
    match e {
        // The other limits are on what a damaged file claims.
        jp2k::Error::LimitExceeded(m) if m.contains("working memory") => Stop::Fail(Error::Alloc {
            got: left.saturating_add(1),
            max: left,
        }),
        jp2k::Error::OutOfMemory => Stop::Fail(Error::OutOfMemory),
        jp2k::Error::Cancelled => Stop::Fail(Error::Cancelled),
        jp2k::Error::Unsupported(_) => Stop::Refuse("jpx"),
        _ => Stop::Refuse("image-data"),
    }
}

impl Raster<'_> {
    /// Reads and decodes the JPX image `sd` of `w` by `h` as `role`. `/BitsPerComponent` and
    /// `/Decode` have no part in it (ISO 32000-1 7.4.9).
    pub(super) fn jpx(
        &mut self,
        mut sd: StreamDict,
        role: Role,
        place: &Place,
        (w, h): (usize, usize),
    ) -> Flow<Layer> {
        // A colour key is compared with samples that a lossy codec has changed.
        let mask = self.entry(&sd.dict, b"Mask")?;
        if role == Role::Stencil || matches!(mask, Some((Object::Array(_), _))) {
            return refuse("jpx");
        }
        drop(mask);
        let pixels = (w as i64).saturating_mul(h as i64);
        let cap = pixels
            .saturating_mul(8)
            .saturating_add(TRAILING_BYTES as i64);
        let (data, _) = self.data(&mut sd, cap, "image-data")?;
        let Some(file) = Jpx::read(&data) else {
            return refuse("image-data");
        };
        let Some((width, height, components)) = file.size() else {
            return refuse("image-data");
        };
        if (width, height) != (w, h) {
            return refuse("image-data");
        }
        // One more for the opacity.
        if file.palette || components.len() > MAX_VALUES + 1 {
            return refuse("jpx");
        }
        let Some(wanted) = file.colors(components.len()) else {
            return refuse("jpx");
        };
        let space = match sd.dict.find(b"ColorSpace") {
            None | Some(Object::Null) => file.space(wanted.len())?,
            Some(o) => self.space(o)?,
        };
        if role == Role::Soft && !matches!(space, Space::Gray) {
            return refuse("color-space");
        }
        let n = space.components();
        if n != wanted.len() {
            return refuse("image-data");
        }
        // All of one depth, and none with fewer samples than the image has pixels.
        let format = wanted.first().and_then(|&c| components.get(c));
        let same = wanted.iter().all(|&c| components.get(c) == format);
        let Some(&[depth, 1, 1]) = format.filter(|_| same) else {
            return refuse("jpx");
        };
        let depth = u32::from(depth & 0x7f) + 1;
        let bits = if depth <= 8 { 8 } else { 16 };
        let indexed = matches!(space, Space::Indexed(_));
        if depth > 16 || indexed && bits == 16 {
            return refuse("jpx");
        }

        self.meter
            .charge(pixels.saturating_mul(components.len() as i64))?;
        let left = self.mem.left();
        let opts = jp2k::Options {
            limits: jp2k::Limits {
                max_alloc: usize::try_from(left).unwrap_or(usize::MAX),
                max_threads: self.lim.max_threads,
                max_pixels: pixels.unsigned_abs(),
                max_output: usize::MAX,
                ..jp2k::Limits::default()
            },
            ..jp2k::Options::default()
        };
        let cancel = self.meter.cancel;
        let planes = jp2k::decode_components(file.codestream, &wanted, &opts, cancel);
        let planes = planes.map_err(|e| stopped(e, left))?;
        let bytes = pixels.unsigned_abs().saturating_mul(2 * n as u64);
        let _planes = self.mem.charge(bytes)?;

        let step = n * bits / 8;
        let stride = w.saturating_mul(step);
        let (mut out, held) = self.mem.alloc_zeroed(stride.saturating_mul(h))?;
        for (c, plane) in planes.iter().enumerate() {
            if plane.pix.len() != w * h {
                return refuse("image-data");
            }
            for (row, from) in out.chunks_exact_mut(stride).zip(plane.pix.chunks_exact(w)) {
                check_cancel(cancel)?;
                for (to, &v) in row.chunks_exact_mut(step).zip(from) {
                    // An index stays as it is.
                    let v = if indexed { v } else { widen(v, depth, bits) };
                    if bits == 8 {
                        to[c] = v as u8;
                    } else {
                        to[2 * c..2 * c + 2].copy_from_slice(&v.to_be_bytes());
                    }
                }
            }
        }

        let spot = space.is_spot();
        Ok(Layer {
            samples: Samples {
                bits,
                step: n,
                stride,
                inverted: false,
                data: Bytes::new(out, 0, Some(held)),
            },
            colors: self.colors(space, None, bits)?,
            ink: false,
            spot,
            key: None,
            grid: self.grid(place, (w, h), false)?,
        })
    }
}

/// The JPX image `sd` of `w` by `h` pixels, with its masks, for
/// [`render_page`](crate::render_page::render_page). It comes out at the size of its mask where
/// that is larger, so that none of the mask is lost. `None` when it cannot be drawn.
pub(crate) fn jpx_image(
    d: &mut Doc,
    sd: StreamDict,
    (mut w, mut h): (i64, i64),
    cancel: &AtomicBool,
) -> Option<Rgba> {
    let lim = *d.limits();
    let mem = d.ctx.xref.mem().clone();
    // Until the size is known.
    let canvas = Canvas::new((0, 0, 0, 0), NOTHING, &lim, &mem).ok()?;
    let mut r = Raster::new(d, lim, mem, canvas, cancel).ok()?;
    // As in `draw_image`, a soft mask overrides the other.
    let mut mask = r.entry(&sd.dict, b"SMask").ok()?;
    if mask.is_none() {
        mask = r.entry(&sd.dict, b"Mask").ok()?;
    }
    if let Some((Object::Stream(m), _)) = &mask {
        w = w.max(r.d.strict_int(&m.dict, b"Width").ok()??);
        h = h.max(r.d.strict_int(&m.dict, b"Height").ok()??);
    }
    drop(mask);
    check("image-pixels", w.saturating_mul(h), lim.image_pixels()).ok()?;
    r.canvas = Canvas::new((0, 0, w, h), NOTHING, &lim, &r.mem).ok()?;
    let ctm = Matrix([w as f64, 0.0, 0.0, -(h as f64), 0.0, h as f64]);
    let gs = State::initial(ctm, w, h);
    r.draw_image(sd, &gs, false).ok()?;
    let mut image = r.canvas.image;
    // From colours over white paper to ones multiplied by their alpha.
    for row in image.pix.chunks_mut(image.stride.max(1)) {
        check_cancel(cancel).ok()?;
        for [rgb @ .., alpha] in row.as_chunks_mut::<4>().0 {
            for v in rgb {
                *v = v.saturating_sub(255 - *alpha);
            }
        }
    }
    Some(image)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_fill_their_range() {
        let cases = [(1, 1, 8, 255), (9, 4, 8, 153), (200, 8, 8, 200)];
        let deep = [(4095, 12, 16, 65535), (2048, 12, 16, 32776), (7, 16, 16, 7)];
        for (v, depth, bits, want) in cases.into_iter().chain(deep) {
            assert_eq!(widen(v, depth, bits), want, "{v} of {depth} bits");
        }
    }

    #[test]
    fn boxes_that_are_damaged_are_not_read() {
        let mut file = JP2_SIGNATURE.to_vec();
        assert!(Jpx::read(&file).is_none());
        for size in [2, 7, 9, u32::MAX] {
            file.truncate(12);
            file.extend_from_slice(&size.to_be_bytes());
            file.extend_from_slice(b"jp2h");
            assert!(Jpx::read(&file).is_none(), "{size}");
        }
        file.truncate(12);
        file.extend_from_slice(b"\0\0\0\x01jp2c\xff\xff\xff\xff\xff\xff\xff\xff\xff\xd9");
        assert!(Jpx::read(&file).is_none());
        assert!(Jpx::read(b"").is_none());
    }
}
