//! Text in simple fonts, Type 1, MMType1, TrueType and Type 3 (ISO 32000-1 9.6), and in the
//! composite ones of [`cid`].
//!
//! Every code that is shown must have a glyph. For a simple font it is found by the rules of 9.6.6
//! from the encoding of the font and of its program; nothing is guessed, and no glyph stands in
//! for a missing one. Only a space may be missing. A simple font without a program is drawn with a
//! bundled face, when its name or flags pick one, and at its own widths.
//!
//! A glyph is a path, flattened and then filled, stroked and kept for the clip as the text
//! rendering mode says. That of a Type 3 font is a content stream, which is run each time. The mode
//! has no part in it (9.3.6), but the editions and the viewers do not agree on whether it can hide
//! such a glyph or clip to it, so those modes are refused.

mod cid;

use super::*;
use crate::render::cff::{
    MAX_CHARSTRING_WORK, NamedCff, cff_builtin_encoding, cff_standard_sid, cff_to_sfnt_encoded,
    cff_to_sfnt_named,
};
use crate::render::encodings::WIN_ANSI;
use crate::render::page::{Subpath, path_points};
use crate::render::sfnt::fixed::Int26_6;
use crate::render::sfnt::{self, Buffer, GlyphIndex, Segment, SegmentOp, TrueType};
use crate::render::substitute::{
    FLAG_SYMBOLIC, substitute_face, substitute_glyphs, substitute_program, substitute_widths,
};
use crate::render::type1::{T1_STD_NAMES, T1Error, T1Font, T1Sink, parse_type1};
use crate::text::glyph_to_unicode;
use cid::{CidGlyphs, Composite};
use pdf::Bytes;
use pdf::object::StreamDict;
use std::cell::OnceCell;

/// The `Nonsymbolic` flag of a font descriptor (ISO 32000-1 table 123).
const FLAG_NONSYMBOLIC: i64 = 1 << 5;

/// What one font is charged for besides its dictionary and its program: the tables of 256 codes.
const FONT_BYTES: u64 = 1 << 16;

/// The longest name of a glyph (ISO 32000-1 annex C).
const MAX_NAME: usize = 127;

/// The most units per em of a CFF program: the outlines are scaled in 32 bits.
const MAX_UPEM: i32 = 16384;

/// What the outline of a glyph is charged for each unit of its work: a segment, and the growth of
/// the vector.
const SEGMENT_BYTES: u64 = 96;

/// What each glyph of a Type 3 font is charged for besides its content: the start of the stream.
const TYPE3_WORK: i64 = 1 << 10;

/// The glyph name of each code, empty where there is none.
type Names = [&'static str; 256];

/// The text part of the graphics state (ISO 32000-1 table 104).
#[derive(Clone)]
pub(super) struct TextState {
    font: Option<Rc<Font>>,
    size: f64,
    char_space: f64,
    word_space: f64,
    /// `Tz` as a factor.
    scale: f64,
    /// `None` in a glyph of a Type 3 font that is shown with one that is not 0, until the glyph sets
    /// its own: viewers do not agree on whether it takes it over.
    leading: Option<f64>,
    rise: f64,
    mode: i64,
    /// In a glyph of a Type 3 font that is shown with parameters that its own text can take over:
    /// viewers do not agree on whether it does.
    unsettled: bool,
}

impl TextState {
    pub(super) fn initial() -> TextState {
        TextState {
            font: None,
            size: 0.0,
            char_space: 0.0,
            word_space: 0.0,
            scale: 1.0,
            leading: Some(0.0),
            rise: 0.0,
            mode: 0,
            unsettled: false,
        }
    }

    /// The move to the next line.
    fn next_line(&self) -> Flow<f64> {
        match self.leading {
            Some(leading) => Ok(-leading),
            None => refuse("text-state"),
        }
    }

    /// Whether the glyphs are added to the clip path.
    fn clips(&self) -> bool {
        self.mode >= 4
    }

    /// The move by `d` along the line. In the vertical writing mode it is down, and `Tz` has no
    /// part in it (ISO 32000-1 9.4.4). `None` when the writing mode is not known.
    fn step(&self, d: f64) -> Option<(f64, f64)> {
        match self.font.as_deref().and_then(|f| f.composite.as_ref()) {
            Some(Err(_)) => None,
            Some(Ok(font)) if font.is_vertical() => Some((0.0, d)),
            _ => Some((d * self.scale, 0.0)),
        }
    }
}

/// What lies between `BT` and `ET`.
pub(super) struct TextObject {
    matrix: Matrix,
    line: Matrix,
    /// Invisible text of unknown width was shown, so the position is not known.
    lost: bool,
    /// That of the last glyph, while they knock each other out, and the soft mask it was painted
    /// through.
    brush: Option<Brush>,
    mask: Option<Rc<SoftMask>>,
    /// The glyphs that it clips to at its end. Their points are held.
    outline: Vec<Subpath>,
    /// The resources of the stream that it is in.
    scope: i64,
}

impl TextObject {
    /// Whether it holds glyphs that are not plain and knock each other out.
    pub(super) fn translucent(&self) -> bool {
        self.brush.as_ref().is_some_and(|b| b.stamp != 0)
    }

    fn set(&mut self, m: Matrix) -> Flow<()> {
        self.line = finite(m)?;
        self.matrix = self.line;
        self.lost = false;
        Ok(())
    }

    fn next_line(&mut self, x: f64, y: f64) -> Flow<()> {
        self.set(Matrix([1.0, 0.0, 0.0, 1.0, x, y]).mul(&self.line))
    }

    /// Moves the text position by `step`, `None` for one that is not known.
    fn advance(&mut self, step: Option<(f64, f64)>) -> Flow<()> {
        let Some((x, y)) = step else {
            self.lost = true;
            return Ok(());
        };
        self.matrix = finite(Matrix([1.0, 0.0, 0.0, 1.0, x, y]).mul(&self.matrix))?;
        Ok(())
    }
}

/// A font resource. Its program is read when a glyph is needed: invisible text needs none.
pub(super) struct Font {
    dict: Dict,
    truetype: bool,
    /// The advance of each code in ems, from `/Widths`.
    widths: Option<Box<[f64; 256]>>,
    /// What a composite font has besides, or why it cannot be read, which counts only when
    /// something visible needs it.
    composite: Option<std::result::Result<Composite, &'static str>>,
    type3: Option<Type3>,
    program: OnceCell<std::result::Result<Program, &'static str>>,
    _held: [Held; 2],
}

/// What a Type 3 font has instead of a program (ISO 32000-1 9.6.5).
struct Type3 {
    /// From glyph space to text space.
    matrix: Matrix,
    /// The reference to the content stream of each code.
    glyphs: Vec<Option<Object>>,
    /// The codes that mean a space, with or without a glyph.
    blank: [bool; 256],
}

/// What draws the glyphs of a font.
struct Program {
    outlines: Outlines,
    /// The units per em of `outlines`.
    upem: f64,
    /// The glyph of each code of a simple font, 0 where it has none. A Type 1 program has no
    /// numbers: 1.
    ids: [u16; 256],
    /// The codes that mean a space, with or without a glyph.
    blank: [bool; 256],
    /// The glyphs of a composite font.
    cids: Option<CidGlyphs>,
    /// The advance of each code in ems, for a bundled face.
    advance: Option<Box<[f64; 256]>>,
    _held: Held,
}

impl Program {
    /// The glyph of `code`, 0 when it has none.
    fn id(&self, code: u16) -> u16 {
        match &self.cids {
            Some(glyphs) => glyphs.glyph(code),
            None => self.ids.get(usize::from(code)).copied().unwrap_or(0),
        }
    }
}

enum Outlines {
    /// The program in an sfnt, and the work of each glyph. One over [`MAX_CHARSTRING_WORK`] is
    /// not drawn.
    Cff(sfnt::Font, Vec<i64>),
    TrueType(TrueType),
    Type1(Box<T1Font>),
}

/// The `/Encoding` of a font.
#[derive(Default)]
struct Encoding {
    present: bool,
    /// It is a dictionary, not a name.
    dictionary: bool,
    /// The encoding that `/Differences` changes, when it is named.
    base: Option<Names>,
    differences: HashMap<u8, Vec<u8>>,
}

impl Encoding {
    /// The glyph name of each code, over `base` when the font names no base encoding.
    fn names(&self, base: Names) -> [&[u8]; 256] {
        let base = self.base.unwrap_or(base);
        std::array::from_fn(|code| match self.differences.get(&(code as u8)) {
            Some(name) => name.as_slice(),
            None => base[code].as_bytes(),
        })
    }
}

const NO_NAMES: Names = [""; 256];

fn names_of(table: &[(u8, &'static str)]) -> Names {
    let mut names = NO_NAMES;
    for &(code, name) in table {
        names[usize::from(code)] = name;
    }
    names
}

fn standard_names() -> Names {
    let names: Vec<&str> = T1_STD_NAMES.split_whitespace().collect();
    std::array::from_fn(|code| match cff_standard_sid(code as u8) {
        0 => "",
        sid => names.get(usize::from(sid)).copied().unwrap_or(""),
    })
}

fn named_encoding(name: &[u8]) -> Flow<Names> {
    match name {
        b"WinAnsiEncoding" => Ok(names_of(&WIN_ANSI)),
        b"MacRomanEncoding" => Ok(sfnt::mac_roman_names()),
        b"StandardEncoding" => Ok(standard_names()),
        _ => refuse("font-encoding"),
    }
}

/// Whether the glyph `name` is a space, which may have no glyph.
fn is_space(name: &[u8]) -> bool {
    let mut text = String::new();
    name == b"space" || glyph_to_unicode(name, &mut text) && matches!(&*text, " " | "\u{a0}")
}

/// Whether `name`, less a subset tag, is a Latin one of the 14 standard fonts, whose own
/// encoding is known: StandardEncoding.
fn is_standard_latin(name: &[u8]) -> bool {
    let tag = name.iter().position(|&b| b == b'+');
    matches!(
        &name[tag.map_or(0, |i| i + 1)..],
        b"Courier"
            | b"Courier-Bold"
            | b"Courier-Oblique"
            | b"Courier-BoldOblique"
            | b"Helvetica"
            | b"Helvetica-Bold"
            | b"Helvetica-Oblique"
            | b"Helvetica-BoldOblique"
            | b"Times-Roman"
            | b"Times-Bold"
            | b"Times-Italic"
            | b"Times-BoldItalic"
    )
}

/// The first code of `s` in a simple font, whether `Tw` widens it, and what follows.
fn next_byte(s: &[u8]) -> Option<(u16, bool, &[u8])> {
    let (code, after) = s.split_first()?;
    Some((u16::from(*code), *code == b' ', after))
}

/// Takes a refusal out of `r`, to be raised when something visible needs what was refused.
pub(super) fn defer<T>(r: Flow<T>) -> Flow<std::result::Result<T, &'static str>> {
    match r {
        Ok(v) => Ok(Ok(v)),
        Err(Stop::Refuse(what)) => Ok(Err(what)),
        Err(e) => Err(e),
    }
}

/// Exactly one string operand.
fn string<'t>(ops: &'t [Token<'_>]) -> Flow<&'t [u8]> {
    match ops {
        [t] if t.kind == Kind::String => Ok(&t.text),
        _ => refuse("operand"),
    }
}

impl Raster<'_> {
    /// An operator of ISO 32000-1 9.3 and 9.4. `text` is the text object it is in.
    pub(super) fn text(
        &mut self,
        op: &[u8],
        ops: &[Token<'_>],
        text: &mut Option<TextObject>,
        gs: &mut State,
        scope: i64,
    ) -> Flow<()> {
        let state = &mut gs.text;
        match op {
            b"Tc" => [state.char_space] = numbers(ops)?,
            b"Tw" => [state.word_space] = numbers(ops)?,
            b"TL" => {
                let [leading] = numbers(ops)?;
                state.leading = Some(leading);
            }
            b"Ts" => [state.rise] = numbers(ops)?,
            b"Tz" => {
                let [percent] = numbers(ops)?;
                state.scale = percent / 100.0;
            }
            b"Tr" => {
                let [v] = numbers(ops)?;
                if v.fract() != 0.0 || !(0.0..=7.0).contains(&v) {
                    return refuse("operand");
                }
                state.mode = v as i64;
            }
            b"Tf" => match ops {
                [font, size] if font.kind == Kind::Name && is_number(size) => {
                    let raw = self.resource(scope, b"Font", &font.text)?;
                    state.font = Some(self.font(&raw)?);
                    state.size = size.num;
                }
                _ => return refuse("operand"),
            },
            b"BT" => {
                let [] = numbers(ops)?;
                let object = TextObject {
                    matrix: IDENTITY,
                    line: IDENTITY,
                    lost: false,
                    brush: None,
                    mask: None,
                    outline: Vec::new(),
                    scope,
                };
                if text.replace(object).is_some() {
                    return refuse("text-object");
                }
            }
            b"ET" => {
                let [] = numbers(ops)?;
                let Some(object) = text.take() else {
                    return refuse("text-object");
                };
                self.clip_to(&object.outline, gs)?;
            }
            _ => match text {
                Some(object) => return self.text_in(op, ops, object, gs),
                None => return refuse("text-object"),
            },
        }
        Ok(())
    }

    /// Clips to the glyphs `outline` (ISO 32000-1 9.3.6). Without any, or with spaces only, the
    /// clip stays as it is.
    fn clip_to(&mut self, outline: &[Subpath], gs: &mut State) -> Flow<()> {
        if outline.is_empty() {
            return Ok(());
        }
        let (meter, mem) = (&mut self.meter, &self.mem);
        gs.clip = gs.clip.intersect(outline, false, meter, mem)?;
        self.points.points -= path_points(outline);
        Ok(())
    }

    /// An operator that only a text object may have: text positioning and showing.
    fn text_in(
        &mut self,
        op: &[u8],
        ops: &[Token<'_>],
        text: &mut TextObject,
        gs: &mut State,
    ) -> Flow<()> {
        match op {
            b"Td" => {
                let [x, y] = numbers(ops)?;
                text.next_line(x, y)
            }
            b"TD" => {
                let [x, y] = numbers(ops)?;
                gs.text.leading = Some(-y);
                text.next_line(x, y)
            }
            b"Tm" => text.set(Matrix(numbers(ops)?)),
            b"T*" => {
                let [] = numbers(ops)?;
                text.next_line(0.0, gs.text.next_line()?)
            }
            b"Tj" => self.show(string(ops)?, text, gs),
            b"'" => {
                let s = string(ops)?;
                text.next_line(0.0, gs.text.next_line()?)?;
                self.show(s, text, gs)
            }
            b"\"" => {
                let [word_space, char_space, s] = ops else {
                    return refuse("operand");
                };
                [gs.text.word_space] = numbers(std::slice::from_ref(word_space))?;
                [gs.text.char_space] = numbers(std::slice::from_ref(char_space))?;
                let s = string(std::slice::from_ref(s))?;
                text.next_line(0.0, gs.text.next_line()?)?;
                self.show(s, text, gs)
            }
            b"TJ" => {
                let [open, items @ .., close] = ops else {
                    return refuse("operand");
                };
                if open.kind != Kind::ArrayOpen || close.kind != Kind::ArrayClose {
                    return refuse("operand");
                }
                for item in items {
                    if is_number(item) {
                        text.advance(gs.text.step(-item.num / 1000.0 * gs.text.size))?;
                    } else {
                        self.show(string(std::slice::from_ref(item))?, text, gs)?;
                    }
                }
                Ok(())
            }
            _ => refuse("operator"),
        }
    }

    /// Shows the string `s`.
    fn show(&mut self, s: &[u8], text: &mut TextObject, gs: &State) -> Flow<()> {
        let state = &gs.text;
        let Some(font) = &state.font else {
            return refuse("font");
        };
        // What the mode does with a glyph (ISO 32000-1 table 106). In a layer that is off nothing
        // is painted, but all that changes the graphics state, as the clip, still does (8.11.3.2).
        let paints = !self.hidden;
        let fills = paints && matches!(state.mode, 0 | 2 | 4 | 6);
        let strokes = paints && matches!(state.mode, 1 | 2 | 5 | 6);
        // Without any of them the text only moves the position.
        let mut visible = fills || strokes || state.clips();
        if font.type3.is_some() {
            if state.clips() || (paints && state.mode == 3) {
                return refuse("text-mode");
            }
            visible = paints;
        }
        if visible && state.unsettled {
            return refuse("text-state");
        }
        let work = match font.composite {
            Some(Ok(ref font)) => font.code_work(),
            _ => 1,
        };
        // The resources of a Type 3 font, over those of the page.
        let own = match font.type3 {
            Some(_) if visible => {
                self.meter.search(&font.dict)?;
                self.entry(&font.dict, b"Resources")?
            }
            _ => None,
        };
        let (own, _own_held) = match own {
            None => (None, None),
            Some((Object::Dict(d), held)) => (Some(d), Some(held)),
            Some(_) => return refuse("font"),
        };
        let scopes = self.d.scopes.len();
        let mut scope = text.scope;
        if own.is_some() {
            scope = self.d.add_scope(own, scope);
        }

        let mut rest = s;
        while !rest.is_empty() {
            self.meter.charge(work)?;
            let next = match font.composite {
                None => next_byte(rest),
                Some(Ok(ref font)) => font.next_code(rest),
                Some(Err(what)) if visible => return refuse(what),
                Some(Err(_)) => None,
            };
            let Some((code, spaced, after)) = next else {
                if visible {
                    return refuse("glyph");
                }
                text.lost = true;
                return Ok(());
            };
            rest = after;
            if visible {
                if text.lost {
                    return refuse("text-position");
                }
                if let Some(type3) = &font.type3 {
                    self.type3_glyph(type3, code, text, gs, scope)?;
                } else {
                    let mut brushes = [None, None];
                    if fills {
                        brushes[0] = Some(self.text_brush(text, gs, false)?);
                    }
                    if strokes {
                        brushes[1] = Some(self.text_brush(text, gs, true)?);
                    }
                    // The stroke replaces the fill below it, as that of a path does. In one colour
                    // that is not opaque the two are one paint.
                    if let [Some(fill), Some(line)] = &brushes
                        && fill.stamp != line.stamp
                    {
                        return refuse("text-knockout");
                    }
                    self.glyph(font, code, text, gs, &brushes)?;
                }
            }
            let Some(width) = self.advance(font, code)? else {
                if visible {
                    return refuse("font-widths");
                }
                text.lost = true;
                return Ok(());
            };
            let word_space = if spaced { state.word_space } else { 0.0 };
            let width = width * state.size + state.char_space + word_space;
            text.advance(state.step(width))?;
        }
        self.d.scopes.truncate(scopes);
        Ok(())
    }

    /// The advance of `code` in ems, `None` when it is not known.
    fn advance(&mut self, font: &Font, code: u16) -> Flow<Option<f64>> {
        if let Some(Ok(font)) = &font.composite {
            return Ok(Some(font.advance(code)));
        }
        if let Some(widths) = &font.widths {
            return Ok(widths.get(usize::from(code)).copied());
        }
        let program = match self.program(font) {
            Ok(p) => p,
            Err(Stop::Refuse(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        // Only the standard fonts may leave out /Widths, so an embedded program is not asked.
        let advance = program.advance.as_ref().filter(|_| program.id(code) != 0);
        Ok(advance.and_then(|a| a.get(usize::from(code)).copied()))
    }

    /// The brush for the next glyph of `text`, or for its outline when `line` is set. The glyphs of
    /// a text object do not mix with each other where they overlap (ISO 32000-1 9.3.8), so those of
    /// one colour are one paint.
    fn text_brush(&mut self, text: &mut TextObject, gs: &State, line: bool) -> Flow<Brush> {
        let (ink, alpha) = if line {
            (&gs.stroke, gs.stroke_alpha)
        } else {
            (&gs.fill, gs.fill_alpha)
        };
        if !gs.text_knockout {
            return self.brush(ink, alpha, gs);
        }
        let pattern = ink.pattern()?.map(Rc::as_ptr);
        if let Some(last) = &text.brush {
            let same_mask = text.mask.as_ref().map(Rc::as_ptr) == gs.mask.as_ref().map(Rc::as_ptr);
            let same_ink = last.rgba == ink.under(alpha)
                && last.source.as_ref().map(Source::pattern) == pattern;
            if same_ink && last.blend == gs.blend && same_mask {
                return Ok(last.clone());
            }
            // What was below the glyphs before is not kept.
            if last.stamp != 0 {
                return refuse("text-knockout");
            }
        }
        let brush = self.brush(ink, alpha, gs)?;
        // Nor is it known where those before are, which it would knock out.
        if text.brush.is_some() && brush.stamp != 0 {
            return refuse("text-knockout");
        }
        text.brush = Some(brush.clone());
        text.mask = gs.mask.clone();
        Ok(brush)
    }

    /// Runs the content stream of the glyph of `code` in a Type 3 font at the position of `text`.
    /// What it lacks is looked for in `scope`.
    fn type3_glyph(
        &mut self,
        font: &Type3,
        code: u16,
        text: &mut TextObject,
        gs: &State,
        scope: i64,
    ) -> Flow<()> {
        let code = usize::from(code);
        let Some(raw) = font.glyphs.get(code).and_then(Option::as_ref) else {
            if font.blank.get(code) == Some(&true) {
                // Not visible: a space.
                return Ok(());
            }
            return refuse("glyph");
        };
        // The glyph is one object to what is below it, and it can paint more than once. When it is
        // opaque that makes no difference.
        let brush = self.text_brush(text, gs, false)?;
        if brush.stamp != 0 || !gs.plain(gs.stroke_alpha) {
            return refuse("glyph-alpha");
        }

        let state = &gs.text;
        let (x, y) = (state.size * state.scale, state.size);
        let place = Matrix([x, 0.0, 0.0, y, 0.0, state.rise]);
        let place = font.matrix.mul(&place).mul(&text.matrix);
        let ctm = finite(place.mul(&gs.ctm))?;
        let [a, b, c, d, ..] = ctm.0;
        if a * d - b * c == 0.0 {
            return refuse("text-matrix");
        }
        self.meter.charge(TYPE3_WORK)?;
        // Not counted as a form: a page of text has thousands.
        self.deepen(self.depth)?;
        let (Object::Stream(content), _held) = self.resolve(raw)? else {
            return refuse("glyph");
        };
        let id = self.d.identify(raw);
        let spaced = [state.char_space, state.word_space, state.rise] != [0.0; 3];
        let inner = State {
            ctm,
            glyph: true,
            // With text knockout a glyph knocks out those below it, so all that it paints is opaque.
            knockout: gs.knockout || gs.text_knockout,
            // Text in it names its own font, or is refused.
            text: TextState {
                unsettled: spaced || state.scale != 1.0 || state.mode != 0,
                leading: (state.leading == Some(0.0)).then_some(0.0),
                ..TextState::initial()
            },
            ..gs.clone()
        };
        self.run_form(&content, id, inner, scope, self.depth)
    }

    /// Draws the glyph of `code` at the position of `text`: filled with the first of `brushes` and
    /// stroked with the second, and kept when the text clips.
    fn glyph(
        &mut self,
        font: &Font,
        code: u16,
        text: &mut TextObject,
        gs: &State,
        brushes: &[Option<Brush>; 2],
    ) -> Flow<()> {
        let program = self.program(font)?;
        let id = program.id(code);
        if id == 0 {
            if program.blank.get(usize::from(code)) == Some(&true) {
                // Not visible: a space.
                return Ok(());
            }
            return refuse("glyph");
        }
        let state = &gs.text;
        let y = state.size / program.upem;
        let x = y * state.scale;
        // The glyphs of a vertical font hang from another point than their own origin.
        let [across, along] = match &font.composite {
            Some(Ok(font)) => font.origin(code).map(|v| v * state.size),
            _ => [0.0; 2],
        };
        let across = across * state.scale;
        // From glyph space, `up` the sign of its y axis and `origin` the x of its text position.
        let place = |up: f64, origin: f64| {
            let (dx, dy) = (-origin * x - across, state.rise - along);
            let glyph = Matrix([x, 0.0, 0.0, up * y, dx, dy]);
            glyph.mul(&text.matrix).mul(&gs.ctm)
        };
        let [a, b, c, d, ..] = place(1.0, 0.0).0;
        if a * d - b * c == 0.0 {
            return refuse("text-matrix");
        }

        // The page may be in the middle of a path.
        let bends = std::mem::take(&mut self.bends);
        let mut path = match &program.outlines {
            Outlines::Cff(cff, work) => {
                let work = work.get(usize::from(id)).copied().unwrap_or(0);
                if work > MAX_CHARSTRING_WORK {
                    return refuse("glyph");
                }
                let _held = self.outline(work)?;
                let mut buffer = Buffer::new(&self.lim);
                let ppem = Int26_6(cff.units_per_em());
                let segments = cff.load_glyph(&mut buffer, GlyphIndex(id), ppem);
                let segments = segments.map_err(|e| Stop::of(e.into(), "glyph"))?;
                self.trace(segments, place(-1.0, 0.0))?
            }
            Outlines::TrueType(program) => {
                let Some((work, origin)) = program.measure(id) else {
                    return refuse("glyph");
                };
                let _held = self.outline(work)?;
                let mut buffer = Buffer::new(&self.lim);
                let segments = program.outline(&mut buffer, id);
                let segments = segments.map_err(|e| Stop::of(e.into(), "glyph"))?;
                self.trace(segments, place(1.0, f64::from(origin)))?
            }
            Outlines::Type1(program) => {
                let charstring = u8::try_from(code).ok().and_then(|c| program.glyph(c));
                let Some(charstring) = charstring else {
                    return refuse("glyph");
                };
                let mut work = 0;
                let mut pen = GlyphPen::new(self, place(1.0, 0.0));
                let drawn = program.interpret_strict(charstring, &mut pen, &mut work);
                let GlyphPen { path, stop, .. } = pen;
                if let Some(stop) = stop {
                    return Err(stop);
                }
                // Known only now, and never more than `MAX_CHARSTRING_WORK`.
                self.meter.charge(work)?;
                if drawn.is_err() {
                    return refuse("glyph");
                }
                path
            }
        };
        // A contour of one point is not visible: fonts keep anchors that way. As a path of the page
        // it would be a dot. It stays, without points, as the bends go by the place of a contour.
        // All others are closed, whether the program says so or not.
        let points = path_points(&path.subs);
        for s in &mut path.subs {
            if s.pts.iter().all(|p| Some(p) == s.pts.first()) {
                s.pts.clear();
            }
            s.closed = true;
        }
        self.points.points -= points - path_points(&path.subs);

        let [fill, line] = brushes;
        if let Some(brush) = fill {
            self.fill(&path, false, gs, brush)?;
        }
        if let Some(brush) = line {
            self.stroke(&path, gs, brush)?;
        }
        if state.clips() {
            // Moved with its points, which stay held.
            let subs = std::mem::take(&mut path.subs);
            let drawn = subs.into_iter().filter(|s| !s.pts.is_empty());
            text.outline.extend(drawn);
        }
        path.reset(&mut self.points);
        self.bends = bends;
        Ok(())
    }

    /// Charges the outline of a glyph that takes `work` to read.
    fn outline(&mut self, work: i64) -> Flow<Held> {
        self.meter.charge(work)?;
        let bytes = work.unsigned_abs().saturating_mul(SEGMENT_BYTES);
        Ok(self.mem.charge(bytes)?)
    }

    /// The path of `segments` under `m`.
    fn trace(&mut self, segments: &[Segment], m: Matrix) -> Flow<Path> {
        let mut pen = GlyphPen::new(self, m);
        for s in segments {
            let [a, b, c] = s.args.map(|p| (f64::from(p.x.0), f64::from(p.y.0)));
            match s.op {
                SegmentOp::MoveTo => pen.start(a)?,
                SegmentOp::LineTo => pen.line(a)?,
                SegmentOp::QuadTo => pen.quadratic(a, b)?,
                SegmentOp::CubeTo => pen.cubic(a, b, c)?,
            }
        }
        Ok(pen.path)
    }

    /// The font that `raw` is or refers to.
    fn font(&mut self, raw: &Object) -> Flow<Rc<Font>> {
        let id = self.d.identify(raw);
        if let Some(font) = self.fonts.get(&id) {
            return Ok(Rc::clone(font));
        }
        let tables = self.mem.charge(FONT_BYTES)?;
        let (Object::Dict(dict), held) = self.resolve(raw)? else {
            return refuse("font");
        };
        let subtype = self.d.strict_name(&dict, b"Subtype")?;
        let (mut truetype, mut composite, mut type3) = (false, None, None);
        match subtype.as_deref() {
            Some(b"Type1" | b"MMType1") => {}
            Some(b"TrueType") => truetype = true,
            Some(b"Type0") => composite = Some(defer(self.composite(&dict))?),
            Some(b"Type3") => type3 = Some(self.type3(&dict)?),
            _ => return refuse("font-type"),
        }
        let widths = match composite {
            None => self.widths(&dict, type3.as_ref())?,
            Some(_) => None,
        };
        if type3.is_some() && widths.is_none() {
            return refuse("font-widths");
        }
        let font = Rc::new(Font {
            widths,
            composite,
            dict,
            truetype,
            type3,
            program: OnceCell::new(),
            _held: [tables, held],
        });
        // A font that is written into the resources has no number, and is read again at each Tf.
        if id >= 0 {
            self.fonts.insert(id, Rc::clone(&font));
        }
        Ok(font)
    }

    /// Reads the Type 3 font `dict`, not its glyphs.
    fn type3(&mut self, dict: &Dict) -> Flow<Type3> {
        let matrix = self.entry_numbers::<6>(dict, b"FontMatrix", "font")?;
        let procs = self.entry(dict, b"CharProcs")?;
        let (Some(matrix), Some((Object::Dict(procs), _held))) = (matrix, procs) else {
            return refuse("font");
        };
        // It turns the advance, which some viewers follow and others do not.
        if matrix[1] != 0.0 {
            return refuse("font-matrix");
        }
        let encoding = self.encoding(dict)?;
        let names = encoding.names(NO_NAMES);
        let mut glyphs = Vec::new();
        glyphs.try_reserve_exact(names.len())?;
        for name in names {
            let mut glyph = None;
            if !name.is_empty() {
                self.meter.search(&procs)?;
                glyph = procs.find(name).filter(|o| matches!(o, Object::Ref(_)));
            }
            glyphs.push(glyph.cloned());
        }
        Ok(Type3 {
            matrix: Matrix(matrix),
            glyphs,
            blank: names.map(is_space),
        })
    }

    /// Applies `/Font [font size]` of a graphics state parameter dictionary.
    pub(super) fn font_entry(&mut self, dict: &Dict, state: &mut TextState) -> Flow<()> {
        let Some((entry, _held)) = self.entry(dict, b"Font")? else {
            return Ok(());
        };
        let Object::Array(entry) = entry else {
            return refuse("object");
        };
        let [font, size] = entry.as_slice() else {
            return refuse("object");
        };
        state.font = Some(self.font(font)?);
        state.size = self.number(size)?;
        Ok(())
    }

    /// The font descriptor of the font `dict`, empty when it has none.
    fn descriptor(&mut self, dict: &Dict) -> Flow<(Dict, Held)> {
        match self.entry(dict, b"FontDescriptor")? {
            None => Ok((Dict::default(), self.mem.hold())),
            Some((Object::Dict(d), held)) => Ok((d, held)),
            Some(_) => refuse("font"),
        }
    }

    /// `/Widths` in ems. Those of a Type 3 font are in glyph space.
    fn widths(&mut self, dict: &Dict, type3: Option<&Type3>) -> Flow<Option<Box<[f64; 256]>>> {
        let Some((widths, _held)) = self.entry(dict, b"Widths")? else {
            return Ok(None);
        };
        let first = self.d.strict_int(dict, b"FirstChar")?;
        let (Object::Array(widths), Some(first)) = (widths, first) else {
            return refuse("font-widths");
        };
        let (descriptor, _descriptor_held) = self.descriptor(dict)?;
        let missing = self.d.strict_number(&descriptor, b"MissingWidth")?;
        let ems = |width: f64| match type3 {
            Some(font) => width * font.matrix.0[0],
            None => width / 1000.0,
        };
        let mut out = Box::new([ems(missing.unwrap_or(0.0)); 256]);
        for (code, width) in (first..=255).zip(&widths) {
            let width = self.number(width)?;
            let slot = usize::try_from(code).ok().and_then(|c| out.get_mut(c));
            if let Some(slot) = slot {
                *slot = ems(width);
            }
        }
        Ok(Some(out))
    }

    fn encoding(&mut self, dict: &Dict) -> Flow<Encoding> {
        let mut encoding = Encoding::default();
        let Some((entry, _held)) = self.entry(dict, b"Encoding")? else {
            return Ok(encoding);
        };
        encoding.present = true;
        let dict = match entry {
            Object::Name(name) => {
                encoding.base = Some(named_encoding(&name)?);
                return Ok(encoding);
            }
            Object::Dict(dict) => dict,
            _ => return refuse("font-encoding"),
        };
        encoding.dictionary = true;
        if let Some(name) = self.d.strict_name(&dict, b"BaseEncoding")? {
            encoding.base = Some(named_encoding(&name)?);
        }
        let Some((differences, _differences_held)) = self.entry(&dict, b"Differences")? else {
            return Ok(encoding);
        };
        let Object::Array(differences) = differences else {
            return refuse("font-encoding");
        };
        let mut next: Option<i64> = None;
        for item in &differences {
            let (item, _item_held) = self.resolve(item)?;
            next = match (item, next) {
                (Object::Integer(code), _) => Some(code),
                (Object::Name(name), Some(code)) if name.len() <= MAX_NAME => {
                    if let Ok(code) = u8::try_from(code) {
                        encoding.differences.insert(code, name);
                    }
                    Some(code.saturating_add(1))
                }
                _ => return refuse("font-encoding"),
            };
        }
        Ok(encoding)
    }

    /// The program of `font`, read the first time. A refusal is kept too: invisible text asks
    /// again at each string.
    fn program<'f>(&mut self, font: &'f Font) -> Flow<&'f Program> {
        let program = match font.program.get() {
            Some(program) => program,
            None => {
                let loaded = defer(self.load(font))?;
                font.program.get_or_init(|| loaded)
            }
        };
        program.as_ref().map_err(|&what| Stop::Refuse(what))
    }

    /// The program in the font descriptor `descriptor`, and its key.
    fn font_file(&mut self, descriptor: &Dict) -> Flow<Option<(&'static [u8], StreamDict, Held)>> {
        let mut found = None;
        for key in [&b"FontFile"[..], b"FontFile2", b"FontFile3"] {
            let Some((file, held)) = self.entry(descriptor, key)? else {
                continue;
            };
            let Object::Stream(file) = file else {
                return refuse("font-program");
            };
            if found.replace((key, *file, held)).is_some() {
                return refuse("font-program");
            }
        }
        Ok(found)
    }

    fn load(&mut self, font: &Font) -> Flow<Program> {
        match font.composite {
            Some(Ok(ref font)) => return self.load_cid(font),
            Some(Err(what)) => return refuse(what),
            None => {}
        }
        let encoding = self.encoding(&font.dict)?;
        let (descriptor, _held) = self.descriptor(&font.dict)?;
        let flags = self.d.strict_int(&descriptor, b"Flags")?.unwrap_or(0);
        let Some((key, mut file, _file_held)) = self.font_file(&descriptor)? else {
            return self.substitute(font, &encoding, flags);
        };
        // A program of another kind than the font says is refused, not replaced.
        let subtype = self.d.strict_name(&file.dict, b"Subtype")?;
        match (key, subtype.as_deref()) {
            (b"FontFile", _) if !font.truetype => {
                let data = self.font_data(&mut file)?;
                self.type1(&data, &encoding)
            }
            (b"FontFile3", Some(b"Type1C")) if !font.truetype => {
                let data = self.font_data(&mut file)?;
                self.type1c(&data, &encoding)
            }
            (b"FontFile2", _) if font.truetype => {
                let data = self.font_data(&mut file)?;
                self.truetype(&data, &encoding, flags)
            }
            _ => refuse("font-program"),
        }
    }

    /// The decoded program in `file`.
    fn font_data(&mut self, file: &mut StreamDict) -> Flow<Bytes> {
        let cap = self.lim.font_program_bytes();
        let meter = &mut self.meter;
        let cancel = meter.cancel;
        let mut charge = |n: usize| meter.charge(n as i64);
        let (data, codec) = match self.d.strict_image_data(file, cap, &mut charge, cancel) {
            Ok(got) => got,
            Err(Error::Limit {
                name: "image-bytes",
                ..
            }) => return refuse("font-program-bytes"),
            Err(e) => return Err(Stop::of(e, "font-program")),
        };
        check("font-program-bytes", data.len() as i64, cap)?;
        if codec.is_some() {
            return refuse("font-program");
        }
        self.font_bytes = self.font_bytes.saturating_add(data.len() as i64);
        let max = self.lim.render_font_bytes();
        check("render-font-bytes", self.font_bytes, max)?;
        Ok(data)
    }

    fn type1(&mut self, data: &[u8], encoding: &Encoding) -> Flow<Program> {
        let len = data.len() as u64;
        // An entry of the glyph table can be 8 bytes of text.
        let mut held = self.mem.charge(32 * len + FONT_BYTES)?;
        self.meter.charge(8 * data.len() as i64)?;
        let Some(mut program) = parse_type1(data) else {
            return refuse("font-program");
        };
        for (own, name) in program.enc.iter_mut().zip(encoding.names(NO_NAMES)) {
            if encoding.base.is_some() || !name.is_empty() {
                *own = name.to_vec();
            }
        }
        let bytes = |v: &Option<Vec<u8>>| v.as_ref().map_or(0, |v| v.len() as u64) + 40;
        let glyphs = program.glyphs.iter();
        let glyphs: u64 = glyphs.map(|(k, v)| k.len() as u64 + bytes(v) + 130).sum();
        let subrs: u64 = program.subrs.iter().map(bytes).sum();
        held.shrink_to(glyphs + subrs + FONT_BYTES);
        Ok(Program {
            upem: program.upem,
            ids: std::array::from_fn(|code| {
                let name = program.enc[code].as_slice();
                let drawn = !matches!(name, b"" | b".notdef");
                u16::from(drawn && program.glyph(code as u8).is_some())
            }),
            blank: std::array::from_fn(|code| is_space(&program.enc[code])),
            outlines: Outlines::Type1(Box::new(program)),
            advance: None,
            cids: None,
            _held: held,
        })
    }

    /// What reading the CFF program `data` takes.
    fn charge_cff(&mut self, data: &[u8]) -> Flow<Held> {
        self.meter.charge(8 * data.len() as i64)?;
        let len = data.len() as u64;
        // An item of an INDEX can be one byte, and is a slice in up to ten vectors and a map.
        let index = 240 * len.min(1 << 16);
        Ok(self.mem.charge(3 * len + index + (1 << 18))?)
    }

    fn type1c(&mut self, data: &[u8], encoding: &Encoding) -> Flow<Program> {
        let held = self.charge_cff(data)?;
        // Also refuses what is keyed by CID, before its tables are read.
        let Some(own) = cff_builtin_encoding(data) else {
            return refuse("font-program");
        };
        let names = encoding.names(NO_NAMES);
        let named = encoding.base.is_some();
        let names = names.map(|name| (named || !name.is_empty()).then_some(name));
        let mut walked = 0;
        let cff = cff_to_sfnt_encoded(data, &names, &mut walked);
        self.meter.charge(walked)?;
        let Some(mut cff) = cff else {
            return refuse("font-program");
        };
        for (id, name) in cff.code2gid.iter_mut().zip(&names) {
            if name.is_some_and(<[u8]>::is_empty) {
                *id = 0;
            }
        }
        let blank = std::array::from_fn(|code| is_space(names[code].unwrap_or(&own[code])));
        self.cff(cff, held, blank)
    }

    /// The program of a CFF that is wrapped for the sfnt parser.
    fn cff(&mut self, cff: NamedCff, mut held: Held, blank: [bool; 256]) -> Flow<Program> {
        let program = sfnt::Font::parse(&cff.sfnt.otf, &self.lim);
        let program = program.map_err(|e| Stop::of(e.into(), "font-program"))?;
        let upem = program.units_per_em();
        if upem > MAX_UPEM {
            return refuse("font-program");
        }
        let len = cff.sfnt.otf.len() as u64;
        held.shrink_to(2 * len + 20 * len.min(1 << 16) + FONT_BYTES);
        Ok(Program {
            outlines: Outlines::Cff(program, cff.sfnt.gate_work),
            upem: f64::from(upem),
            ids: cff.code2gid,
            blank,
            cids: None,
            advance: None,
            _held: held,
        })
    }

    /// The TrueType program `data`, and its charge.
    fn sfnt(&mut self, data: &[u8]) -> Flow<(TrueType, Held)> {
        let len = data.len() as u64;
        let mut held = self.mem.charge(8 * len + FONT_BYTES)?;
        self.meter.charge(data.len() as i64)?;
        let mut copy = Vec::new();
        copy.try_reserve_exact(data.len())?;
        copy.extend_from_slice(data);
        let Some(program) = TrueType::parse(copy) else {
            return refuse("font-program");
        };
        // The copy, and four bytes for each entry of two in `loca`.
        held.shrink_to(3 * len + FONT_BYTES);
        Ok((program, held))
    }

    fn truetype(&mut self, data: &[u8], encoding: &Encoding, flags: i64) -> Flow<Program> {
        let (program, held) = self.sfnt(data)?;
        let symbolic = flags & FLAG_SYMBOLIC != 0 || !encoding.present;
        let symbolic = symbolic && flags & FLAG_NONSYMBOLIC == 0;
        let mut base = NO_NAMES;
        if !symbolic {
            base = standard_names();
        }
        let mut names = encoding.names(base);
        // The last step of 9.6.6.4 for an `/Encoding` dictionary.
        if encoding.dictionary && !symbolic {
            for (code, (name, standard)) in (0..=255).zip(names.iter_mut().zip(standard_names())) {
                if name.is_empty() && !encoding.differences.contains_key(&code) {
                    *name = standard.as_bytes();
                }
            }
        }
        self.meter.charge(program.encoding_work())?;
        let ids = program.glyph_ids(&names, symbolic);
        Ok(Program {
            upem: f64::from(program.units_per_em()),
            outlines: Outlines::TrueType(program),
            ids,
            blank: names.map(is_space),
            cids: None,
            advance: None,
            _held: held,
        })
    }

    /// The bundled face for a font without a program.
    fn substitute(&mut self, font: &Font, encoding: &Encoding, flags: i64) -> Flow<Program> {
        let Some(name) = self.d.strict_name(&font.dict, b"BaseFont")? else {
            return refuse("font");
        };
        let (Some(path), Some(data), Some(table), Some(widths)) = (
            substitute_face(&name, flags),
            substitute_program(&name, flags),
            substitute_glyphs(&name, flags),
            substitute_widths(&name, flags),
        ) else {
            return refuse("font-substitute");
        };
        let table = names_of(table);
        let own_codes = flags & FLAG_SYMBOLIC != 0 && encoding.base.is_none();
        // Symbol and ZapfDingbats have an encoding of their own.
        let base = if matches!(path, "fonts/FoxitSymbol.cff" | "fonts/FoxitDingbats.cff") {
            table
        } else if own_codes && !is_standard_latin(&name) {
            // The codes are those of the font that is not there: only `/Differences` names any.
            if encoding.differences.is_empty() {
                return refuse("font-encoding");
            }
            NO_NAMES
        } else {
            standard_names()
        };
        let names = encoding.names(base);
        let held = self.charge_cff(data)?;
        let codes: Vec<(u8, &str)> = (0..=255)
            .zip(&names)
            .filter_map(|(code, name)| Some((code, std::str::from_utf8(name).ok()?)))
            .filter(|(_, name)| !name.is_empty())
            .collect();
        let Some(cff) = cff_to_sfnt_named(data, &codes, &[]) else {
            return refuse("font-program");
        };
        let mut advance = Box::new(cff.advance);
        for &(code, width) in widths {
            let name = table[usize::from(code)].as_bytes();
            for (slot, _) in advance.iter_mut().zip(&names).filter(|(_, n)| **n == name) {
                *slot = width;
            }
        }
        self.meter.charge(cff.sfnt.gate_work.iter().sum())?;
        let mut program = self.cff(cff, held, names.map(is_space))?;
        for width in advance.iter_mut() {
            *width /= program.upem;
        }
        program.advance = Some(advance);
        Ok(program)
    }
}

/// Draws the outline of a glyph into a path in device space.
struct GlyphPen<'p, 'a> {
    r: &'p mut Raster<'a>,
    m: Matrix,
    path: Path,
    /// Why drawing stopped, when a [`T1Sink`] call failed.
    stop: Option<Stop>,
}

impl<'p, 'a> GlyphPen<'p, 'a> {
    fn new(r: &'p mut Raster<'a>, m: Matrix) -> GlyphPen<'p, 'a> {
        GlyphPen {
            r,
            m,
            path: Path::default(),
            stop: None,
        }
    }

    fn start(&mut self, (x, y): (f64, f64)) -> Flow<()> {
        let p = device(&self.m, x, y)?;
        self.path.move_to(&mut self.r.points, p)?;
        self.r.hold_path()
    }

    fn line(&mut self, (x, y): (f64, f64)) -> Flow<()> {
        if !self.path.has {
            return refuse("glyph");
        }
        let p = device(&self.m, x, y)?;
        self.path.line_to(&mut self.r.points, p)?;
        self.r.hold_path()
    }

    fn quadratic(&mut self, control: (f64, f64), end: (f64, f64)) -> Flow<()> {
        let c = device(&self.m, control.0, control.1)?;
        let end = device(&self.m, end.0, end.1)?;
        // The cubic with the same points.
        let toward = |p: Point| Point {
            x: p.x + (c.x - p.x) * 2.0 / 3.0,
            y: p.y + (c.y - p.y) * 2.0 / 3.0,
        };
        self.curve(toward(self.path.cur), toward(end), end)
    }

    fn cubic(&mut self, c1: (f64, f64), c2: (f64, f64), end: (f64, f64)) -> Flow<()> {
        let c1 = device(&self.m, c1.0, c1.1)?;
        let c2 = device(&self.m, c2.0, c2.1)?;
        let end = device(&self.m, end.0, end.1)?;
        self.curve(c1, c2, end)
    }

    fn curve(&mut self, c1: Point, c2: Point, end: Point) -> Flow<()> {
        if !self.path.has {
            return refuse("glyph");
        }
        let p = [self.path.cur, c1, c2, end];
        self.r.curve(&mut self.path, p, CURVE_DEPTH)
    }

    /// Keeps why `drawn` stopped: a [`T1Error`] cannot hold it.
    fn keep(&mut self, drawn: Flow<()>) -> std::result::Result<(), T1Error> {
        drawn.map_err(|stop| {
            self.stop = Some(stop);
            T1Error::Skip
        })
    }
}

impl T1Sink for GlyphPen<'_, '_> {
    fn move_to(&mut self, x: f64, y: f64) -> std::result::Result<(), T1Error> {
        let drawn = self.start((x, y));
        self.keep(drawn)
    }

    fn line_to(&mut self, x: f64, y: f64) -> std::result::Result<(), T1Error> {
        let drawn = self.line((x, y));
        self.keep(drawn)
    }

    fn curve_to(
        &mut self,
        x1: f64,
        y1: f64,
        x2: f64,
        y2: f64,
        x3: f64,
        y3: f64,
    ) -> std::result::Result<(), T1Error> {
        let drawn = self.cubic((x1, y1), (x2, y2), (x3, y3));
        self.keep(drawn)
    }
}

#[cfg(test)]
mod tests;
