//! The page rasteriser for output that replaces the page: it draws all of a page or refuses it.
//!
//! [`super::page`] makes thumbnails and skips what it cannot draw. Here an operator, resource or
//! value that is damaged or not supported is [`Error::Unrenderable`], and nothing is skipped in
//! silence: an early return without paint is only for what the PDF specification says is not
//! visible, with a comment that says why.
//!
//! Supported so far: path fills and strokes, clip paths, DeviceGray, DeviceRGB and DeviceCMYK,
//! images with their masks, Form XObjects, filled or invisible text in Type 1, TrueType and
//! composite fonts, constant alpha in the Normal blend mode, and the appearance streams of
//! annotations. Other fonts, stroked text, shadings, patterns, other transparency and optional
//! content are refused. There is no colour management: CMYK is converted the naive way, and an ICC
//! profile is taken for the device space with as many components.
//!
//! The entry point is [`Document::flatten_page`](crate::opendoc::Document::flatten_page).

mod annot;
mod image;
mod scan;
mod stroke;
mod text;

use super::page::{
    Budget, Path, Point, cmyk_color, display_turn, gray_color, raster_size, rect_op, rgb_color,
};
use crate::content::{BBox, IDENTITY, Kind, Lexer, MAX_NATIVE_DEPTH, Matrix, Token};
use crate::error::{Error, Result};
use crate::image::{Rect, Rgba};
use crate::limits::{Limits, check, check_cancel};
use crate::pdfdoc::{Dict, Doc, Object, StreamDict};
use pdf::{Held, Mem};
use scan::{Clip, scan, snap};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use stroke::{Bend, Pen, stroke};
use text::{Font, TextObject, TextState};

/// A page drawn by [`Document::flatten_page`](crate::opendoc::Document::flatten_page).
#[derive(Debug, Clone, PartialEq)]
pub struct Flat {
    /// The visible page, upright (`/Rotate` is applied) and opaque.
    pub image: Rgba,
    /// What the pixels of `image` need.
    pub class: Class,
    /// The size of the upright page in points, `/UserUnit` applied.
    pub width_pt: f64,
    pub height_pt: f64,
}

/// The least colour model that holds every pixel of a [`Flat`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Every pixel is black or white.
    Bitonal,
    /// Every pixel is a shade of gray.
    Gray,
    Color,
}

/// The largest device coordinate that is drawn. Past it a pixel is no longer exact.
const MAX_COORDINATE: f64 = 1e12;

/// How far a line segment may lie from the piece of curve it stands for, in pixels.
const CURVE_TOL: f64 = 0.2;

/// The halvings of one curve. A piece that is still not flat after them is refused.
const CURVE_DEPTH: u32 = 32;

/// What one flattened point is charged for: the point, its subpath when it starts one or its
/// [`Bend`] when it is on a curve, and the growth of the vectors.
const POINT_BYTES: u64 = 192;

/// What a piece of a stroke is charged for besides its pixels: the set-up of its scan, and each
/// point of its outline.
const PIECE_WORK: i64 = 64;
const PIECE_POINT_WORK: i64 = 8;

/// The caps on the document, not on the page: what is left of them depends on the calls before.
const DOCUMENT_CAPS: [&str; 4] = [
    "objects",
    "parsed-bytes",
    "file-stream-bytes",
    "total-decode-bytes",
];

/// Why drawing stopped.
enum Stop {
    /// The page cannot be drawn: [`Error::Unrenderable`].
    Refuse(&'static str),
    /// The call failed, which says nothing about the page.
    Fail(Error),
}

type Flow<T> = std::result::Result<T, Stop>;

impl Stop {
    /// A cap on the page is a refusal by the name of the cap, and damaged input one for `what`.
    fn of(e: Error, what: &'static str) -> Stop {
        match e {
            Error::Limit { name, .. } if !DOCUMENT_CAPS.contains(&name) => Stop::Refuse(name),
            Error::Limit { .. } | Error::Alloc { .. } => Stop::Fail(e),
            Error::OutOfMemory | Error::Cancelled => Stop::Fail(e),
            _ => Stop::Refuse(what),
        }
    }
}

impl<E: Into<Error>> From<E> for Stop {
    fn from(e: E) -> Stop {
        Stop::of(e.into(), "object")
    }
}

fn refuse<T>(what: &'static str) -> Flow<T> {
    Err(Stop::Refuse(what))
}

/// The work of one page against `Limits::max_raster_work`.
struct Meter<'a> {
    used: i64,
    max: i64,
    cancel: &'a AtomicBool,
}

impl Meter<'_> {
    /// `n` more units, charged before the work is done. It also looks at the cancel flag: no loop
    /// runs longer than a pixel row between two charges.
    fn charge(&mut self, n: i64) -> Result<()> {
        check_cancel(self.cancel)?;
        self.used = self.used.saturating_add(n);
        check("raster-work", self.used, self.max)
    }

    /// The charge for a search of `dict`, made before it: a key that is not there costs a decode
    /// of every key.
    fn search(&mut self, dict: &Dict) -> Result<()> {
        self.charge(dict.0.keys().map(|k| k.len() as i64 + 1).sum())
    }
}

/// The colour spaces that are drawn.
#[derive(Clone, Copy, PartialEq)]
enum Space {
    Gray,
    Rgb,
    Cmyk,
}

fn device_space(name: &[u8]) -> Option<Space> {
    match name {
        b"DeviceGray" => Some(Space::Gray),
        b"DeviceRGB" => Some(Space::Rgb),
        b"DeviceCMYK" => Some(Space::Cmyk),
        _ => None,
    }
}

/// A current colour.
#[derive(Clone, Copy)]
struct Ink {
    space: Space,
    rgba: [u8; 4],
}

impl Ink {
    /// The initial colour of `space`, black in all three (ISO 32000-1 8.6.8).
    fn initial(space: Space) -> Ink {
        Ink {
            space,
            rgba: [0, 0, 0, 255],
        }
    }

    /// The colour at `alpha`.
    fn under(self, alpha: u8) -> [u8; 4] {
        let [r, g, b, _] = self.rgba;
        [r, g, b, alpha]
    }

    /// The colour the operands of a colour operator name in `space`.
    fn of(space: Space, ops: &[Token<'_>]) -> Flow<Ink> {
        let rgba = match space {
            Space::Gray => gray_color(&numbers::<1>(ops)?),
            Space::Rgb => rgb_color(&numbers::<3>(ops)?),
            Space::Cmyk => cmyk_color(&numbers::<4>(ops)?),
        };
        Ok(Ink { space, rgba })
    }
}

/// How a paint goes onto the canvas.
#[derive(Clone, Copy)]
struct Brush {
    /// The colour, and its alpha.
    rgba: [u8; 4],
    /// The number of the paint in [`Raster::stamps`]; 0 when it is opaque and needs none.
    stamp: u32,
}

/// The graphics state that `q` saves.
#[derive(Clone)]
struct State {
    ctm: Matrix,
    fill: Ink,
    stroke: Ink,
    pen: Pen,
    /// Overprint for fills.
    overprint: bool,
    /// Overprint for strokes.
    stroke_overprint: bool,
    clip: Clip,
    text: TextState,
    /// `ca` and `CA`, as parts of 255.
    fill_alpha: u8,
    stroke_alpha: u8,
    /// `AIS`.
    alpha_is_shape: bool,
    /// `TK`.
    text_knockout: bool,
    /// In a knockout group: a paint hides what the group painted below it, however little of the
    /// paint itself is to be seen.
    knockout: bool,
}

/// Exactly `N` number operands.
fn numbers<const N: usize>(ops: &[Token<'_>]) -> Flow<[f64; N]> {
    match <&[Token<'_>; N]>::try_from(ops) {
        Ok(ops) if ops.iter().all(is_number) => Ok(ops.each_ref().map(|t| t.num)),
        _ => refuse("operand"),
    }
}

/// A number that parsed in full.
fn is_number(t: &Token<'_>) -> bool {
    t.kind == Kind::Number && !t.damaged
}

/// Exactly one name operand.
fn name<'t>(ops: &'t [Token<'_>]) -> Flow<&'t [u8]> {
    match ops {
        [t] if t.kind == Kind::Name => Ok(&t.text),
        _ => refuse("operand"),
    }
}

/// A user space point in device space.
fn device(m: &Matrix, x: f64, y: f64) -> Flow<Point> {
    let (x, y) = m.apply(x, y);
    // Also false for NaN.
    if x.abs() <= MAX_COORDINATE && y.abs() <= MAX_COORDINATE {
        Ok(Point { x, y })
    } else {
        refuse("coordinate")
    }
}

/// `m`, unless it overflowed.
fn finite(m: Matrix) -> Flow<Matrix> {
    if m.0.iter().all(|v| v.is_finite()) {
        Ok(m)
    } else {
        refuse("coordinate")
    }
}

/// Draws page `page` of `d` at `dpi`; see
/// [`Document::flatten_page`](crate::opendoc::Document::flatten_page).
pub(crate) fn flatten(d: &mut Doc, page: usize, dpi: f64, cancel: &AtomicBool) -> Result<Flat> {
    if !dpi.is_finite() || dpi <= 0.0 {
        return Err(Error::Malformed(format!(
            "byblos: flatten_page: {dpi} dpi is not a positive finite number"
        )));
    }
    let pages = d.page_count();
    if page == 0 || page > pages {
        return Err(Error::Malformed(format!(
            "byblos: flatten_page: page {page} out of range 1..{pages}"
        )));
    }
    draw(d, page, dpi, cancel).map_err(|stop| match stop {
        Stop::Refuse(what) => Error::Unrenderable { page, what },
        Stop::Fail(e) => e,
    })
}

fn draw(d: &mut Doc, page: usize, dpi: f64, cancel: &AtomicBool) -> Flow<Flat> {
    let lim = *d.limits();
    let mem = d.ctx.xref.mem().clone();
    let p = d.strict_page(page, cancel);
    let p = p.map_err(|e| Stop::of(e, "page"))?;
    let _content = mem.charge(p.content.len() as u64)?;
    let annots = d.strict_annots(page, cancel);
    let annots = annots.map_err(|e| Stop::of(e, "annotation"))?;
    let anew = !annots.is_empty() && d.strict_need_appearances()?;

    // The canvas is the crop box in pixels, rounded up.
    let b = p.crop_box;
    let (width, height) = (b.urx - b.llx, b.ury - b.lly);
    let pixels = |points: f64| snap(points * p.user_unit * dpi / 72.0);
    let device_box = BBox {
        llx: 0.0,
        lly: 0.0,
        urx: pixels(width),
        ury: pixels(height),
    };
    let size = raster_size(&device_box, 1.0, &lim);
    let (w, h, fw, fh) = size.map_err(|e| Stop::of(e, "page-box"))?;
    // A turn that is not a multiple of 90 rounds down to one.
    let turn = p.rotate / 90 * 90;
    let on_side = turn == 90 || turn == 270;
    let (w, h) = if on_side { (h, w) } else { (w, h) };
    let _canvas = mem.charge((w as u64).saturating_mul(h as u64).saturating_mul(4))?;
    let mut image = Rgba::new(Rect::new(0, 0, w, h), &lim)?;
    image.pix.fill(0xff);

    let s = p.user_unit * dpi / 72.0;
    let ctm = Matrix([s, 0.0, 0.0, -s, -b.llx * s, b.ury * s]).mul(&display_turn(turn, fw, fh));
    let black = Ink::initial(Space::Gray);
    let base = State {
        ctm: finite(ctm)?,
        fill: black,
        stroke: black,
        pen: Pen::initial(),
        overprint: false,
        stroke_overprint: false,
        clip: Clip::new(w, h),
        text: TextState::initial(),
        fill_alpha: u8::MAX,
        stroke_alpha: u8::MAX,
        alpha_is_shape: false,
        text_knockout: true,
        knockout: false,
    };
    let mut r = Raster {
        d,
        lim,
        path_held: mem.charge(0)?,
        stamps_held: mem.hold(),
        mem,
        meter: Meter {
            used: 0,
            max: lim.raster_work(),
            cancel,
        },
        points: Budget::new(&lim),
        bends: Vec::new(),
        image,
        forms: 0,
        fonts: HashMap::new(),
        font_bytes: 0,
        stamps: Vec::new(),
        last_stamp: 0,
    };
    // Only `/K` of the page's own /Group is read: in the Normal blend mode a group paints the same
    // as its elements do, unless they knock each other out.
    r.default_spaces(p.scope)?;
    let state = State {
        knockout: p.knockout,
        ..base.clone()
    };
    r.run(&p.content, state, p.scope, 0)?;
    for a in &annots {
        r.annotation(a, &base, turn != 0, anew)?;
    }

    let class = classify(&r.image, cancel)?;
    let (width, height) = (width * p.user_unit, height * p.user_unit);
    let (width_pt, height_pt) = if on_side {
        (height, width)
    } else {
        (width, height)
    };
    Ok(Flat {
        image: r.image,
        class,
        width_pt,
        height_pt,
    })
}

fn classify(image: &Rgba, cancel: &AtomicBool) -> Result<Class> {
    let mut class = Class::Bitonal;
    for row in image.pix.chunks(image.stride.max(1)) {
        check_cancel(cancel)?;
        for p in row.chunks_exact(4) {
            if p[0] != p[1] || p[1] != p[2] {
                return Ok(Class::Color);
            }
            if p[0] != 0 && p[0] != 255 {
                class = Class::Gray;
            }
        }
    }
    Ok(class)
}

/// The canvas, the document and the budgets of one page.
struct Raster<'a> {
    d: &'a mut Doc,
    lim: Limits,
    mem: Mem,
    meter: Meter<'a>,
    /// The flattened points held, against `Limits::max_path_points`.
    points: Budget,
    /// The segments of the current path that stand for a piece of a curve, in order.
    bends: Vec<Bend>,
    /// The ledger charge of the points and the bends, at their highest so far.
    path_held: Held,
    image: Rgba,
    /// Form XObjects drawn so far.
    forms: i64,
    /// The fonts used so far, by object number.
    fonts: HashMap<i64, Rc<Font>>,
    /// The font programs held, against `Limits::max_render_font_bytes`.
    font_bytes: i64,
    /// The number of the last paint that marked each pixel, among those that are not opaque: such
    /// a paint marks a pixel once. Empty until the first of them.
    stamps: Vec<u32>,
    last_stamp: u32,
    stamps_held: Held,
}

impl Raster<'_> {
    /// Draws one content stream: the page's, or a form's.
    fn run(&mut self, src: &[u8], mut gs: State, scope: i64, depth: i64) -> Flow<()> {
        // Reading the stream, and the copies of names and strings its tokens hold.
        self.meter.charge(src.len() as i64)?;
        let _tokens = self.mem.charge(src.len() as u64)?;
        let mut lexer = Lexer::new(src);
        let mut ops: Vec<Token<'_>> = Vec::new();
        let mut stack: Vec<State> = Vec::new();
        let mut path = Path::default();
        // The rule of a `W` or `W*` that the next painting operator applies: true for even-odd.
        let mut pending_clip: Option<bool> = None;
        let mut text = None;
        let mut compatibility = 0usize;
        loop {
            self.meter.charge(1)?;
            let next = lexer.next_token();
            let Some(tok) = next.map_err(|e| Stop::of(e, "content-syntax"))? else {
                break;
            };
            // Glyphs that are not opaque mark their pixels once in a text object, so a paint
            // between them would take them away for good.
            let translucent = text.as_ref().is_some_and(TextObject::translucent);
            if tok.kind == Kind::InlineImage {
                if translucent {
                    return refuse("text-knockout");
                }
                let [] = numbers(&ops)?;
                self.inline_image(&tok, &gs, scope)?;
                continue;
            }
            let literal = matches!(tok.text.as_ref(), b"true" | b"false" | b"null");
            if tok.kind != Kind::Keyword || literal {
                check("operands", ops.len() as i64 + 1, self.lim.operands())?;
                ops.push(tok);
                continue;
            }

            let op: &[u8] = &tok.text;
            match op {
                // Graphics state.
                // Not in a text object (ISO 32000-1 figure 9): what the text matrix is after `Q`
                // is not settled.
                b"q" | b"Q" if text.is_some() => return refuse("text-object"),
                b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" | b"Do"
                    if translucent =>
                {
                    return refuse("text-knockout");
                }
                b"q" => {
                    let [] = numbers(&ops)?;
                    check("q-depth", stack.len() as i64 + 1, self.lim.gstate_depth())?;
                    stack.push(gs.clone());
                }
                b"Q" => {
                    let [] = numbers(&ops)?;
                    // A `Q` without its `q` has no state to restore.
                    if let Some(saved) = stack.pop() {
                        gs = saved;
                    }
                }
                b"cm" => gs.ctm = finite(Matrix(numbers(&ops)?).mul(&gs.ctm))?,
                b"gs" => self.ext_gstate(name(&ops)?, &mut gs, scope)?,
                b"w" => {
                    let [v] = numbers(&ops)?;
                    gs.pen.set_width(v)?;
                }
                b"J" => {
                    let [v] = numbers(&ops)?;
                    gs.pen.set_cap(v)?;
                }
                b"j" => {
                    let [v] = numbers(&ops)?;
                    gs.pen.set_join(v)?;
                }
                b"M" => {
                    let [v] = numbers(&ops)?;
                    gs.pen.set_miter_limit(v)?;
                }
                b"d" => match ops.as_slice() {
                    [open, dash @ .., close, phase]
                        if open.kind == Kind::ArrayOpen
                            && close.kind == Kind::ArrayClose
                            && is_number(phase)
                            && dash.iter().all(is_number) =>
                    {
                        let dash = dash.iter().map(|t| t.num).collect();
                        gs.pen.set_dash(dash, phase.num, &self.mem)?;
                    }
                    _ => return refuse("operand"),
                },
                // Hints: there is no colour management, and curves are flattened to 0.2 pixels.
                b"ri" => {
                    name(&ops)?;
                }
                b"i" => {
                    let [_] = numbers(&ops)?;
                }

                // Colour.
                b"g" => gs.fill = Ink::of(Space::Gray, &ops)?,
                b"G" => gs.stroke = Ink::of(Space::Gray, &ops)?,
                b"rg" => gs.fill = Ink::of(Space::Rgb, &ops)?,
                b"RG" => gs.stroke = Ink::of(Space::Rgb, &ops)?,
                b"k" => gs.fill = Ink::of(Space::Cmyk, &ops)?,
                b"K" => gs.stroke = Ink::of(Space::Cmyk, &ops)?,
                b"cs" => gs.fill = Ink::initial(self.space(name(&ops)?, scope)?),
                b"CS" => gs.stroke = Ink::initial(self.space(name(&ops)?, scope)?),
                b"sc" | b"scn" => gs.fill = Ink::of(gs.fill.space, &ops)?,
                b"SC" | b"SCN" => gs.stroke = Ink::of(gs.stroke.space, &ops)?,

                // Path construction.
                b"m" => {
                    let [x, y] = numbers(&ops)?;
                    path.move_to(&mut self.points, device(&gs.ctm, x, y)?)?;
                }
                b"re" => self.rect(&mut path, numbers(&ops)?, &gs.ctm)?,
                b"l" | b"c" | b"v" | b"y" | b"h" if !path.has => return refuse("path"),
                b"l" => {
                    let [x, y] = numbers(&ops)?;
                    path.line_to(&mut self.points, device(&gs.ctm, x, y)?)?;
                }
                b"c" => {
                    let [x1, y1, x2, y2, x, y] = numbers(&ops)?;
                    let c1 = device(&gs.ctm, x1, y1)?;
                    let c2 = device(&gs.ctm, x2, y2)?;
                    let end = device(&gs.ctm, x, y)?;
                    let p = [path.cur, c1, c2, end];
                    self.curve(&mut path, p, CURVE_DEPTH)?;
                }
                b"v" => {
                    let [x2, y2, x, y] = numbers(&ops)?;
                    let c2 = device(&gs.ctm, x2, y2)?;
                    let end = device(&gs.ctm, x, y)?;
                    let p = [path.cur, path.cur, c2, end];
                    self.curve(&mut path, p, CURVE_DEPTH)?;
                }
                b"y" => {
                    let [x1, y1, x, y] = numbers(&ops)?;
                    let c1 = device(&gs.ctm, x1, y1)?;
                    let end = device(&gs.ctm, x, y)?;
                    let p = [path.cur, c1, end, end];
                    self.curve(&mut path, p, CURVE_DEPTH)?;
                }
                b"h" => {
                    let [] = numbers(&ops)?;
                    self.close(&mut path)?;
                }

                // Clipping and painting.
                b"W" | b"W*" => {
                    let [] = numbers(&ops)?;
                    pending_clip = Some(op == b"W*");
                }
                b"f" | b"F" | b"f*" | b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                    let [] = numbers(&ops)?;
                    if matches!(op, b"s" | b"b" | b"b*") {
                        self.close(&mut path)?;
                    }
                    self.paint_path(&path, op, &gs)?;
                    // The clip applies after the paint (ISO 32000-1 8.5.4).
                    if let Some(even_odd) = pending_clip.take() {
                        // A clip path that encloses nothing would hide the rest of the page.
                        if path.subs.iter().all(|s| s.pts.len() < 2) {
                            return refuse("path");
                        }
                        let (meter, mem) = (&mut self.meter, &self.mem);
                        gs.clip = gs.clip.intersect(&path.subs, even_odd, meter, mem)?;
                    }
                    path.reset(&mut self.points);
                    self.bends.clear();
                }
                b"sh" => return refuse("shading"),
                b"Do" => self.xobject(name(&ops)?, &gs, scope, depth)?,

                // Text.
                b"BT" | b"ET" | b"Tj" | b"TJ" | b"'" | b"\"" | b"Td" | b"TD" | b"Tm" | b"T*"
                | b"Tf" | b"Tr" | b"Tc" | b"Tw" | b"Tz" | b"TL" | b"Ts" => {
                    self.text(op, &ops, &mut text, &mut gs, scope)?;
                }

                // Marked content paints nothing itself. Its end needs no action: the only tag
                // that matters is refused where it starts.
                b"BMC" | b"BDC" | b"MP" | b"DP" => match ops.first() {
                    Some(t) if t.kind == Kind::Name && t.text.as_ref() == b"OC" => {
                        return refuse("optional-content");
                    }
                    Some(t) if t.kind == Kind::Name => {}
                    _ => return refuse("operand"),
                },
                b"EMC" => {
                    let [] = numbers(&ops)?;
                }

                // Only a Type 3 glyph may use d0 and d1, and only an inline image ID and EI.
                b"d0" | b"d1" | b"ID" | b"EI" => return refuse("operator"),
                b"BX" => compatibility += 1,
                b"EX" if compatibility > 0 => compatibility -= 1,
                // Between BX and EX an unknown operator is ignored (ISO 32000-1 7.8.2).
                _ if compatibility > 0 => {}
                _ => return refuse("operator"),
            }
            ops.clear();
            self.hold_path()?;
        }
        // Operands or a path that nothing uses, or a text object that does not end: the stream was
        // cut off.
        if !ops.is_empty() || !path.subs.is_empty() || text.is_some() {
            return refuse("content-end");
        }
        Ok(())
    }

    /// Closes the last subpath of `path`.
    fn close(&mut self, path: &mut Path) -> Flow<()> {
        // A closed single point paints one pixel, or a dot with round caps, and a lone `m` nothing
        // (ISO 32000-1 8.5.3.2 and 8.5.3.3). The second point tells them apart.
        if path.subs.last().is_some_and(|s| s.pts.len() == 1) {
            let start = path.cur;
            path.line_to(&mut self.points, start)?;
        }
        path.close();
        Ok(())
    }

    /// Charges the flattened points held now, and their bends, to the ledger.
    fn hold_path(&mut self) -> Flow<()> {
        let points = self.points.points.unsigned_abs();
        let need = points.saturating_mul(POINT_BYTES);
        let more = need.saturating_sub(self.path_held.bytes());
        self.path_held.grow_by(more)?;
        Ok(())
    }

    /// Adds the cubic `p` to `path`, which ends at `p[0]`, as line segments within [`CURVE_TOL`]
    /// of it. The thumbnail flattener measures from the line through the ends, which loses a
    /// curve that runs past them, and stops at a depth whatever error is left.
    fn curve(&mut self, path: &mut Path, p: [Point; 4], depth: u32) -> Flow<()> {
        self.meter.charge(1)?;
        let [p0, c1, c2, p3] = p;
        // The curve is inside the hull of its points, so controls near the chord keep it near.
        if off_segment(c1, p0, p3) <= CURVE_TOL && off_segment(c2, p0, p3) <= CURVE_TOL {
            path.line_to(&mut self.points, p3)?;
            let sub = path.subs.len().saturating_sub(1);
            let points = path.subs.last().map_or(0, |s| s.pts.len());
            let end = (sub, points.saturating_sub(1));
            self.bends.push(Bend { end, c1, c2 });
            return self.hold_path();
        }
        if depth == 0 {
            return refuse("coordinate");
        }
        // de Casteljau split at t = 1/2.
        let mid = |a: Point, b: Point| Point {
            x: (a.x + b.x) / 2.0,
            y: (a.y + b.y) / 2.0,
        };
        let (ab, bc, cd) = (mid(p0, c1), mid(c1, c2), mid(c2, p3));
        let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
        let half = mid(abc, bcd);
        self.curve(path, [p0, ab, abc, half], depth - 1)?;
        self.curve(path, [half, bcd, cd, p3], depth - 1)
    }

    /// Adds the rectangle `[x, y, width, height]` to `path`.
    fn rect(&mut self, path: &mut Path, r: [f64; 4], m: &Matrix) -> Flow<()> {
        let [x, y, w, h] = r;
        for (x, y) in [(x, y), (x + w, y), (x + w, y + h), (x, y + h)] {
            device(m, x, y)?;
        }
        rect_op(&mut self.points, path, &r, m)?;
        Ok(())
    }

    /// Fills and strokes `path` as the painting operator `op` says.
    fn paint_path(&mut self, path: &Path, op: &[u8], gs: &State) -> Flow<()> {
        let even_odd = op.ends_with(b"*");
        let fills = !matches!(op, b"S" | b"s" | b"n");
        let strokes = !matches!(op, b"f" | b"F" | b"f*" | b"n");
        // The stroke replaces the fill below it and does not mix with it (ISO 32000-1 11.7.4.4). So
        // it goes first, and the fill leaves out what it marked.
        if fills && strokes && gs.stroke_alpha < u8::MAX {
            // An invisible one would erase the edge of the fill, which not every viewer does.
            if gs.stroke_alpha == 0 {
                return refuse("constant-alpha");
            }
            let brush = self.brush(gs.stroke, gs.stroke_alpha, gs)?;
            self.stroke(path, gs, brush)?;
            let rgba = gs.fill.under(gs.fill_alpha);
            return self.fill(path, even_odd, gs, Brush { rgba, ..brush });
        }
        if fills {
            let brush = self.brush(gs.fill, gs.fill_alpha, gs)?;
            self.fill(path, even_odd, gs, brush)?;
        }
        if strokes {
            let brush = self.brush(gs.stroke, gs.stroke_alpha, gs)?;
            self.stroke(path, gs, brush)?;
        }
        Ok(())
    }

    /// The brush for one paint in `ink` under `alpha`.
    fn brush(&mut self, ink: Ink, alpha: u8, gs: &State) -> Flow<Brush> {
        let rgba = ink.under(alpha);
        if alpha == u8::MAX {
            return Ok(Brush { rgba, stamp: 0 });
        }
        if gs.knockout {
            return refuse("knockout-group");
        }
        if gs.alpha_is_shape {
            return refuse("alpha-is-shape");
        }
        if self.stamps.is_empty() {
            let size = self.image.pix.len() / 4;
            // Clearing is far cheaper than painting.
            self.meter.charge(size as i64 / 8 + 1)?;
            self.stamps_held.grow_by((size as u64).saturating_mul(4))?;
            self.stamps.try_reserve_exact(size)?;
            self.stamps.resize(size, 0);
        }
        let Some(stamp) = self.last_stamp.checked_add(1) else {
            return refuse("raster-work");
        };
        self.last_stamp = stamp;
        Ok(Brush { rgba, stamp })
    }

    /// Paints the inside of `path`.
    fn fill(&mut self, path: &Path, even_odd: bool, gs: &State, brush: Brush) -> Flow<()> {
        // Overprint keeps the inks below, which an RGB canvas has lost. Without CMYK it has no
        // effect.
        if gs.overprint && gs.fill.space == Space::Cmyk {
            return refuse("overprint");
        }
        let (image, stamps, clip) = (&mut self.image, &mut self.stamps, &gs.clip);
        let (meter, mem) = (&mut self.meter, &self.mem);
        scan(&path.subs, even_odd, clip, meter, mem, |y, x0, x1| {
            paint(image, stamps, clip, brush, y, x0, x1);
        })
    }

    /// Paints the outline of `path`.
    fn stroke(&mut self, path: &Path, gs: &State, brush: Brush) -> Flow<()> {
        // As for a fill.
        if gs.stroke_overprint && gs.stroke.space == Space::Cmyk {
            return refuse("overprint");
        }
        let (image, stamps, clip) = (&mut self.image, &mut self.stamps, &gs.clip);
        let (meter, mem) = (&mut self.meter, &self.mem);
        let (subs, bends) = (&path.subs, &self.bends);
        let points = self.lim.path_points();
        stroke(subs, bends, &gs.pen, &gs.ctm, points, mem, |piece| {
            meter.charge(PIECE_WORK + PIECE_POINT_WORK * piece.pts.len() as i64)?;
            let piece = std::slice::from_ref(piece);
            scan(piece, false, clip, meter, mem, |y, x0, x1| {
                paint(image, stamps, clip, brush, y, x0, x1);
            })
        })
    }

    /// The raw resource `name`, if a scope declares it. The search is charged by the size of
    /// every dictionary it looks in.
    fn lookup(&mut self, scope: i64, category: &[u8], name: &[u8]) -> Flow<Option<Object>> {
        let meter = &mut self.meter;
        let doc = &mut self.d;
        let found = doc.strict_resource_charged(scope, category, name, |d| meter.search(d));
        found.map_err(|e| Stop::of(e, "resource"))
    }

    /// The raw resource `name`, which the page must have.
    fn resource(&mut self, scope: i64, category: &[u8], name: &[u8]) -> Flow<Object> {
        match self.lookup(scope, category, name)? {
            Some(o) => Ok(o),
            None => refuse("resource"),
        }
    }

    /// The object `o` refers to, and the charge for the copy.
    fn resolve(&mut self, o: &Object) -> Flow<(Object, Held)> {
        let found = self.d.strict_resolve(o);
        let o = found.map_err(|e| Stop::of(e, "resource"))?;
        let size = o.copy_bytes();
        self.meter.charge(i64::try_from(size).unwrap_or(i64::MAX))?;
        let held = self.mem.charge(size)?;
        Ok((o, held))
    }

    /// Refuses a scope that redefines the device colour spaces (ISO 32000-1 8.6.5.6).
    fn default_spaces(&mut self, scope: i64) -> Flow<()> {
        for key in [&b"DefaultGray"[..], b"DefaultRGB", b"DefaultCMYK"] {
            if self.lookup(scope, b"ColorSpace", key)?.is_some() {
                return refuse("default-color-space");
            }
        }
        Ok(())
    }

    /// The colour space the operand of `cs` or `CS` names.
    fn space(&mut self, name: &[u8], scope: i64) -> Flow<Space> {
        if let Some(s) = device_space(name) {
            return Ok(s);
        }
        if name == b"Pattern" {
            return refuse("pattern");
        }
        let raw = self.resource(scope, b"ColorSpace", name)?;
        let (o, _held) = self.resolve(&raw)?;
        // A device space is a name, alone or as the only element of an array.
        let (family, alone) = match &o {
            Object::Name(n) => (n.as_slice(), true),
            Object::Array(a) => match a.as_slice() {
                [Object::Name(n), rest @ ..] => (n.as_slice(), rest.is_empty()),
                _ => return refuse("color-space"),
            },
            _ => return refuse("color-space"),
        };
        match device_space(family) {
            Some(s) if alone => Ok(s),
            _ if family == b"Pattern" => refuse("pattern"),
            _ => refuse("color-space"),
        }
    }

    /// Applies the graphics state parameter dictionary `name`. The list of keys is closed: one
    /// that is not known refuses.
    fn ext_gstate(&mut self, name: &[u8], gs: &mut State, scope: i64) -> Flow<()> {
        let raw = self.resource(scope, b"ExtGState", name)?;
        let (Object::Dict(g), _held) = self.resolve(&raw)? else {
            return refuse("resource");
        };
        for key in g.0.keys() {
            match key.as_slice() {
                // The choice between two ways to round the edges of a stroke.
                b"Type" | b"SA" => {}
                b"Font" => self.font_entry(&g, &mut gs.text)?,
                b"LW" => self.pen_entry(&g, key, &mut gs.pen, Pen::set_width)?,
                b"LC" => self.pen_entry(&g, key, &mut gs.pen, Pen::set_cap)?,
                b"LJ" => self.pen_entry(&g, key, &mut gs.pen, Pen::set_join)?,
                b"ML" => self.pen_entry(&g, key, &mut gs.pen, Pen::set_miter_limit)?,
                b"D" => self.dash_entry(&g, &mut gs.pen)?,
                // Precision, and the making of separations and halftones, which has no part here.
                b"RI" | b"FL" | b"SM" | b"BG" | b"BG2" | b"UCR" | b"UCR2" | b"HT" | b"HTO" => {}
                // How to read an overprint, which is refused itself.
                b"OPM" | b"UseBlackPtComp" => {}
                // Read below.
                b"OP" | b"op" => {}
                b"CA" => gs.stroke_alpha = self.alpha_entry(&g, key, gs.stroke_alpha)?,
                b"ca" => gs.fill_alpha = self.alpha_entry(&g, key, gs.fill_alpha)?,
                b"AIS" => {
                    let v = self.d.strict_bool(&g, key)?;
                    gs.alpha_is_shape = v.unwrap_or(gs.alpha_is_shape);
                }
                b"TK" => {
                    let v = self.d.strict_bool(&g, key)?;
                    gs.text_knockout = v.unwrap_or(gs.text_knockout);
                }
                b"BM" => self.only_names(&g, key, &[b"Normal", b"Compatible"], "blend-mode")?,
                b"SMask" => self.only_names(&g, key, &[b"None"], "soft-mask")?,
                b"TR" | b"TR2" => {
                    self.only_names(&g, key, &[b"Identity", b"Default"], "transfer-function")?;
                }
                _ => return refuse("ext-gstate"),
            }
        }
        // Without `op`, `OP` also sets the overprint of fills (ISO 32000-1 table 58).
        let both = self.d.strict_bool(&g, b"OP")?;
        if let Some(v) = both {
            gs.stroke_overprint = v;
        }
        if let Some(v) = self.d.strict_bool(&g, b"op")?.or(both) {
            gs.overprint = v;
        }
        Ok(())
    }

    /// The alpha constant `dict[key]` as a part of 255, `old` when there is none.
    fn alpha_entry(&mut self, dict: &Dict, key: &[u8], old: u8) -> Flow<u8> {
        match self.d.strict_number(dict, key)? {
            None => Ok(old),
            Some(v) if v >= 0.0 => Ok((v.min(1.0) * 255.0).round() as u8),
            Some(_) => refuse("constant-alpha"),
        }
    }

    /// Applies the number `dict[key]`, if there is one, to `pen`.
    fn pen_entry(
        &mut self,
        dict: &Dict,
        key: &[u8],
        pen: &mut Pen,
        set: fn(&mut Pen, f64) -> Flow<()>,
    ) -> Flow<()> {
        match self.d.strict_number(dict, key)? {
            Some(v) => set(pen, v),
            None => Ok(()),
        }
    }

    /// Applies `/D [array phase]` of `dict`, if there is one, to `pen`.
    fn dash_entry(&mut self, dict: &Dict, pen: &mut Pen) -> Flow<()> {
        let raw = match dict.find(b"D") {
            None | Some(Object::Null) => return Ok(()),
            Some(o) => o,
        };
        let (Object::Array(entry), _held) = self.resolve(raw)? else {
            return refuse("object");
        };
        let [dash, phase] = entry.as_slice() else {
            return refuse("object");
        };
        let (Object::Array(dash), _dash_held) = self.resolve(dash)? else {
            return refuse("object");
        };
        let mut lens = Vec::new();
        lens.try_reserve_exact(dash.len())?;
        for o in &dash {
            lens.push(self.number(o)?);
        }
        let phase = self.number(phase)?;
        pen.set_dash(lens, phase, &self.mem)
    }

    /// The number `o` is or refers to.
    fn number(&mut self, o: &Object) -> Flow<f64> {
        match self.d.strict_resolve(o)? {
            Object::Integer(i) => Ok(i as f64),
            Object::Float(f) if f.is_finite() => Ok(f),
            _ => refuse("object"),
        }
    }

    /// Refuses `dict[key]` for `what` unless it is absent or one of `names`.
    fn only_names(
        &mut self,
        dict: &Dict,
        key: &[u8],
        names: &[&[u8]],
        what: &'static str,
    ) -> Flow<()> {
        match self.d.strict_entry(dict, key)? {
            None => Ok(()),
            Some(Object::Name(n)) if names.contains(&n.as_slice()) => Ok(()),
            Some(_) => refuse(what),
        }
    }

    /// Draws the XObject `name`: an image, or a form (ISO 32000-1 8.10).
    fn xobject(&mut self, name: &[u8], outer: &State, scope: i64, depth: i64) -> Flow<()> {
        let raw = self.resource(scope, b"XObject", name)?;
        let (Object::Stream(sd), _held) = self.resolve(&raw)? else {
            return refuse("xobject");
        };
        let subtype = self.d.strict_name(&sd.dict, b"Subtype")?;
        let is_image = match subtype.as_deref() {
            Some(b"Form") => false,
            Some(b"Image") => true,
            _ => return refuse("xobject"),
        };
        if self.d.strict_entry(&sd.dict, b"OC")?.is_some() {
            return refuse("optional-content");
        }
        if is_image {
            return self.draw_image(*sd, outer, false);
        }
        let id = self.d.identify(&raw);
        self.form(&sd, id, outer, scope, depth)
    }

    /// `/Matrix` and `/BBox` of a form.
    fn form_box(&mut self, form: &Dict) -> Flow<(Matrix, [f64; 4])> {
        let matrix = self.entry_numbers::<6>(form, b"Matrix")?;
        match self.entry_numbers::<4>(form, b"BBox")? {
            Some(bbox) => Ok((matrix.map_or(IDENTITY, Matrix), bbox)),
            None => refuse("form"),
        }
    }

    /// Draws the form `sd`, which is object `id`.
    fn form(
        &mut self,
        sd: &StreamDict,
        id: i64,
        outer: &State,
        scope: i64,
        depth: i64,
    ) -> Flow<()> {
        let max_depth = self.lim.form_depth().min(MAX_NATIVE_DEPTH);
        check("form-depth", depth + 1, max_depth)?;
        self.forms += 1;
        check("form-invocations", self.forms, self.lim.form_invocations())?;

        let (matrix, [x0, y0, x1, y1]) = self.form_box(&sd.dict)?;
        let bbox = [x0, y0, x1 - x0, y1 - y0];
        let mut gs = outer.clone();
        // A group is painted as one object, and starts with opaque paints. In the Normal blend
        // mode that is the same as painting its elements when the group itself is opaque and they
        // do not knock each other out (ISO 32000-1 11.4.6 and 11.6.6).
        let meter = &mut self.meter;
        if let Some(knockout) = self.d.strict_group(&sd.dict, |d| meter.search(d))? {
            if gs.fill_alpha < u8::MAX {
                return refuse("transparency-group");
            }
            gs.stroke_alpha = u8::MAX;
            gs.knockout |= knockout;
        }
        gs.ctm = finite(matrix.mul(&gs.ctm))?;
        let mut path = Path::default();
        self.rect(&mut path, bbox, &gs.ctm)?;
        let (meter, mem) = (&mut self.meter, &self.mem);
        gs.clip = gs.clip.intersect(&path.subs, false, meter, mem)?;
        path.reset(&mut self.points);

        // Charged while the scope holds the copy: many invocations can name one large dictionary.
        let (resources, _resources_held) = match sd.dict.find(b"Resources") {
            None | Some(Object::Null) => (None, None),
            Some(o) => match self.resolve(o)? {
                (Object::Dict(d), held) => (Some(d), Some(held)),
                _ => return refuse("object"),
            },
        };
        let cached = self.d.page_forms.get(&id).cloned();
        let content = match cached {
            Some(c) => c,
            None => {
                let c = self.d.strict_stream_content(sd, self.meter.cancel);
                let c = c.map_err(|e| Stop::of(e, "form"))?;
                self.d.page_forms.insert(id, Arc::clone(&c));
                c
            }
        };
        let scopes = self.d.scopes.len();
        let inner = self.d.add_scope(resources, scope);
        self.default_spaces(inner)?;
        // The page may be in the middle of a path.
        let bends = std::mem::take(&mut self.bends);
        self.run(&content, gs, inner, depth + 1)?;
        self.bends = bends;
        self.d.scopes.truncate(scopes);
        Ok(())
    }

    /// `dict[key]` as `N` numbers, `None` when absent. The array is charged, and its length
    /// checked, before the elements are read.
    fn entry_numbers<const N: usize>(&mut self, dict: &Dict, key: &[u8]) -> Flow<Option<[f64; N]>> {
        let raw = match dict.find(key) {
            None | Some(Object::Null) => return Ok(None),
            Some(o) => o,
        };
        let (Object::Array(a), _held) = self.resolve(raw)? else {
            return refuse("object");
        };
        if a.len() != N {
            return refuse("form");
        }
        let mut out = [0.0; N];
        for (v, o) in out.iter_mut().zip(&a) {
            *v = self.number(o)?;
        }
        Ok(Some(out))
    }
}

/// The distance from `p` to the segment `a`-`b`.
fn off_segment(p: Point, a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let (px, py) = (p.x - a.x, p.y - a.y);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        ((px * dx + py * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    f64::hypot(px - t * dx, py - t * dy)
}

/// Paints `color` over the pixel `p` in the Normal blend mode (ISO 32000-1 11.3.6), at `alpha` of
/// 255. The pixel stays opaque.
fn mix(p: &mut [u8], color: [u8; 3], alpha: u8) {
    let alpha = u32::from(alpha);
    for (d, s) in p.iter_mut().zip(color) {
        let mixed = u32::from(s) * alpha + u32::from(*d) * (255 - alpha);
        *d = ((mixed + 127) / 255) as u8;
    }
}

/// Paints the pixels `x0..x1` of row `y` that `clip` shows. They are inside the canvas. `stamps`
/// is [`Raster::stamps`].
fn paint(
    image: &mut Rgba,
    stamps: &mut [u32],
    clip: &Clip,
    brush: Brush,
    y: i64,
    x0: i64,
    x1: i64,
) {
    let ends = (image.pix_offset(x0, y), image.pix_offset(x1 - 1, y));
    let (Some(first), Some(last)) = ends else {
        return;
    };
    let Some(row) = image.pix.get_mut(first..last + 4) else {
        return;
    };
    let shown = clip.row(y, x0, x1);
    let Brush { rgba, stamp } = brush;
    if stamp != 0 {
        let Some(stamps) = stamps.get_mut(first / 4..last / 4 + 1) else {
            return;
        };
        let [r, g, b, alpha] = rgba;
        let (pixels, _) = row.as_chunks_mut::<4>();
        for (i, (p, s)) in pixels.iter_mut().zip(stamps).enumerate() {
            if *s != stamp && shown.is_none_or(|on| on.get(i) == Some(&true)) {
                *s = stamp;
                mix(p, [r, g, b], alpha);
            }
        }
        return;
    }
    let pixels = row.chunks_exact_mut(4);
    match shown {
        None => pixels.for_each(|p| p.copy_from_slice(&rgba)),
        Some(on) => {
            for (p, on) in pixels.zip(on) {
                if *on {
                    p.copy_from_slice(&rgba);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
