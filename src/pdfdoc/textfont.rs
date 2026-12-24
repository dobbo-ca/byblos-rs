//! What text extraction needs of a `/Font` (not a Go file): how its strings split into codes,
//! each code's Unicode value and advance width. Nothing is drawn, and a font program is read
//! only for its built-in encoding.

use super::doc::{Doc, seam};
use crate::error::{Error, Result};
use crate::render::cff::{cff_builtin_encoding, cff_to_sfnt_named};
use crate::render::encodings::{SYMBOL, WIN_ANSI};
use crate::render::sfnt::mac_roman_decode;
use crate::render::substitute::{
    FLAG_SYMBOLIC, substitute_face, substitute_glyphs, substitute_program, substitute_widths,
};
use crate::render::type1::{t1_encoding, t1_sections, t1_std_encoding};
use crate::text::cmap::CMap;
use crate::text::glyph_to_unicode;
use pdf::Held;
use pdf::object::{Dict, Object};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// The ledger charge of one [`TextFont`]: its two 256-entry tables.
const TEXT_FONT_BYTES: u64 = 16 << 10;

/// The most work of one extraction: a unit for each code space range tried for a code (at
/// least one a code), and for each byte of an indirect object read for a font or annotation.
pub(crate) const MAX_TEXT_WORK: u64 = 1 << 30;

/// The advance, in ems, of a glyph nothing states the width of.
const DEFAULT_ADVANCE: f64 = 0.5;

#[derive(Debug)]
struct ToUnicode {
    map: CMap,
    _held: Held,
}

#[derive(Debug)]
struct CidWidths {
    w: HashMap<u16, f64>,
    _held: Held,
}

/// The table of a font program's built-in encoding.
#[derive(Debug)]
struct Builtin {
    table: Vec<String>,
    _held: Held,
}

/// What [`Doc::text_font`] keeps: fonts by object number, `/ToUnicode` maps by the stream's,
/// built-in encodings by the font file's, `/W` by the array's, and the substitute faces'
/// advances by face.
#[derive(Debug, Default)]
pub(crate) struct TextCache {
    /// Spent of [`MAX_TEXT_WORK`].
    work: u64,
    fonts: BTreeMap<i64, Arc<TextFont>>,
    cmaps: BTreeMap<i64, Option<Arc<ToUnicode>>>,
    builtins: BTreeMap<i64, Option<Arc<Builtin>>>,
    cid_widths: BTreeMap<i64, Arc<CidWidths>>,
    faces: BTreeMap<&'static str, Arc<HashMap<char, f64>>>,
}

/// One font, as text extraction reads it.
#[derive(Debug)]
pub struct TextFont {
    /// Bytes per code; 0 takes the `/ToUnicode` code space ranges.
    code_len: usize,
    to_unicode: Option<Arc<ToUnicode>>,
    /// Simple fonts: the text of each code by its encoding, empty when unknown.
    encoding: Vec<String>,
    /// Simple fonts: the advance of each code, in ems.
    advances: Vec<f64>,
    /// Type0 fonts: `/W` and `/DW`, in thousandths of an em. `/W` is empty unless the CID of
    /// a code is known (Identity).
    cid_widths: Option<Arc<CidWidths>>,
    dw: f64,
    type0: bool,
    /// The height of an em in text space at font size 1: 1, except in Type3.
    em: f64,
    _held: Held,
}

impl TextFont {
    /// The code at the start of `bytes` and its length; `None` when `bytes` is empty.
    pub fn next_code(&self, bytes: &[u8]) -> Option<(u32, usize)> {
        let n = match self.code_len {
            0 => self
                .to_unicode
                .as_ref()
                .and_then(|t| t.map.code_len(bytes))
                .unwrap_or(2),
            n => n,
        };
        let n = n.min(bytes.len());
        let code = bytes.get(..n)?;
        let code = code.iter().fold(0u32, |v, &b| (v << 8) | u32::from(b));
        (n > 0).then_some((code, n))
    }

    /// Appends the text of `code`: from `/ToUnicode`, else from the encoding. False, with
    /// `out` unchanged, when neither has it.
    pub fn unicode(&self, code: u32, out: &mut String) -> bool {
        if let Some(t) = &self.to_unicode
            && t.map.lookup(code, out)
        {
            return true;
        }
        match usize::try_from(code)
            .ok()
            .and_then(|c| self.encoding.get(c))
        {
            Some(s) if !s.is_empty() => {
                out.push_str(s);
                true
            }
            _ => false,
        }
    }

    /// The work of one [`Self::next_code`].
    pub(crate) fn code_work(&self) -> u64 {
        match (self.code_len, &self.to_unicode) {
            (0, Some(t)) => t.map.code_work().max(1),
            _ => 1,
        }
    }

    /// The height of an em in text space units at font size 1.
    pub fn em(&self) -> f64 {
        self.em
    }

    /// The advance of `code` in ems (text space units at font size 1).
    pub fn advance(&self, code: u32) -> f64 {
        if self.type0 {
            let w = u16::try_from(code)
                .ok()
                .and_then(|c| self.cid_widths.as_ref()?.w.get(&c));
            return w.copied().unwrap_or(self.dw) / 1000.0;
        }
        usize::try_from(code)
            .ok()
            .and_then(|c| self.advances.get(c))
            .copied()
            .unwrap_or(0.0)
    }
}

/// The code to text table of a named base encoding, `None` for a name it does not know.
fn base_encoding(name: &[u8]) -> Option<Vec<String>> {
    let mut out = vec![String::new(); 256];
    match name {
        b"WinAnsiEncoding" => set_names(&mut out, &WIN_ANSI),
        b"MacRomanEncoding" => {
            for (code, slot) in (0u8..=255).zip(&mut out) {
                if code >= 32 && code != 127 {
                    // PDF keeps the currency sign where Mac OS put the euro.
                    let c = if code == 0xdb {
                        '\u{a4}'
                    } else {
                        mac_roman_decode(code)
                    };
                    slot.push(c);
                }
            }
        }
        b"StandardEncoding" => out = from_names(&t1_std_encoding()),
        _ => return None,
    }
    Some(out)
}

fn set_names(out: &mut [String], table: &[(u8, &str)]) {
    for &(code, name) in table {
        if let Some(slot) = out.get_mut(usize::from(code)) {
            glyph_to_unicode(name.as_bytes(), slot);
        }
    }
}

fn from_names(names: &[Vec<u8>; 256]) -> Vec<String> {
    names
        .iter()
        .map(|n| {
            let mut s = String::new();
            glyph_to_unicode(n, &mut s);
            s
        })
        .collect()
}

impl Doc {
    /// Adds `n` to the work done.
    ///
    /// # Errors
    /// [`Error::Limit`] `text-work` past [`MAX_TEXT_WORK`].
    pub(crate) fn text_charge(&mut self, n: u64) -> Result<()> {
        self.text.work = self.text.work.saturating_add(n);
        if self.text.work > MAX_TEXT_WORK {
            return Err(Error::Limit {
                name: "text-work",
                got: i64::try_from(self.text.work).unwrap_or(i64::MAX),
                max: MAX_TEXT_WORK as i64,
            });
        }
        Ok(())
    }

    /// Charges a copy of the object `o` refers to, before it is made: what is shared is
    /// copied again by everything that names it. A direct object is part of its holder.
    pub(crate) fn text_cost(&mut self, o: Option<&Object>) -> Result<()> {
        let Some(o @ Object::Ref(_)) = o else {
            return Ok(());
        };
        let n = self.ctx.xref.dereference(o).map_or(0, |t| t.copy_bytes());
        self.text_charge(n)
    }

    /// Resolves the named `/Font` resource for text extraction, with the id that
    /// [`Doc::font`] would give it. `None` when the name is not a font dictionary. A stream
    /// over its decode cap leaves the font without it and is reported by [`Doc::err`].
    ///
    /// # Errors
    /// [`Error::Alloc`], [`Error::OutOfMemory`], [`Error::Cancelled`].
    pub fn text_font(
        &mut self,
        sc: i64,
        name: &[u8],
        cancel: &AtomicBool,
    ) -> Result<Option<(i64, Arc<TextFont>)>> {
        let Some(obj) = self.lookup_resource(sc, b"Font", name) else {
            return Ok(None);
        };
        let id = self.identify(&obj);
        if let Some(f) = self.text.fonts.get(&id) {
            return Ok(Some((id, Arc::clone(f))));
        }
        self.text_cost(Some(&obj))?;
        let Object::Dict(dict) = self.deref(&obj) else {
            return Ok(None);
        };
        for key in [
            "Encoding",
            "FontDescriptor",
            "Widths",
            "FontMatrix",
            "FontBBox",
            "DescendantFonts",
        ] {
            self.text_cost(dict.0.get(key.as_bytes()))?;
        }
        let held = self.ctx.xref.mem().charge(TEXT_FONT_BYTES)?;
        let mut font = TextFont {
            code_len: 1,
            to_unicode: self.load_to_unicode(&dict, cancel)?,
            encoding: Vec::new(),
            advances: Vec::new(),
            cid_widths: None,
            dw: 1000.0,
            type0: dict.name_entry(b"Subtype") == Some(b"Type0".as_slice()),
            em: 1.0,
            _held: held,
        };
        if font.type0 {
            self.composite(&dict, &mut font)?;
        } else {
            self.simple(&dict, &mut font, cancel)?;
        }
        if dict.name_entry(b"Subtype") == Some(b"Type3".as_slice()) {
            font.em = self.type3_em(&dict, &font.advances);
        }
        let font = Arc::new(font);
        // A synthetic id is never reused, so caching it would only hold memory.
        if id >= 0 {
            self.text.fonts.insert(id, Arc::clone(&font));
        }
        Ok(Some((id, font)))
    }

    fn load_to_unicode(
        &mut self,
        dict: &Dict,
        cancel: &AtomicBool,
    ) -> Result<Option<Arc<ToUnicode>>> {
        // Streams are always indirect (ISO 32000-1 7.3.8).
        let Some(o @ Object::Ref(r)) = dict.0.get(b"ToUnicode".as_slice()) else {
            return Ok(None);
        };
        if let Some(t) = self.text.cmaps.get(&r.num) {
            return Ok(t.clone());
        }
        let t = self.read_to_unicode(o, cancel)?;
        self.text.cmaps.insert(r.num, t.clone());
        Ok(t)
    }

    fn read_to_unicode(
        &mut self,
        o: &Object,
        cancel: &AtomicBool,
    ) -> Result<Option<Arc<ToUnicode>>> {
        let mut sd = match self.ctx.xref.dereference_stream_dict(o) {
            Ok((Some(sd), _)) => sd,
            Ok(_) => return Ok(None),
            Err(e) => {
                self.note(e);
                return Ok(None);
            }
        };
        match self.decode(&mut sd, false, cancel) {
            Ok(()) => {}
            Err(e @ (Error::Alloc { .. } | Error::OutOfMemory | Error::Cancelled)) => {
                return Err(e);
            }
            // Over a cap: noted. Damaged: a font without the map.
            Err(e) => {
                self.note_err(e);
                return Ok(None);
            }
        }
        let Some(content) = &sd.content else {
            return Ok(None);
        };
        let map = CMap::parse(content, &self.lim, cancel)?;
        let _held = self.ctx.xref.mem().charge(map.bytes())?;
        Ok(Some(Arc::new(ToUnicode { map, _held })))
    }

    /// The code length and widths of a Type0 font (ISO 32000-1 9.7).
    fn composite(&mut self, dict: &Dict, font: &mut TextFont) -> Result<()> {
        let identity = matches!(
            self.get_deref(dict, b"Encoding"),
            Object::Name(n) if n == b"Identity-H" || n == b"Identity-V"
        );
        font.code_len = if identity { 2 } else { 0 };
        let descendants = self.array_entry(dict, b"DescendantFonts");
        self.text_cost(descendants.first())?;
        let Some(Object::Dict(desc)) = descendants.first().map(|o| self.deref(o)) else {
            return Ok(());
        };
        if let Some(n) = desc.0.get(b"DW".as_slice()).and_then(|o| self.number(o)) {
            font.dw = n;
        }
        // Another encoding maps codes to CIDs through a CMap that is not read, so no code can
        // be looked up in /W.
        if !identity {
            return Ok(());
        }
        let num = match desc.0.get(b"W".as_slice()) {
            Some(Object::Ref(r)) => Some(r.num),
            _ => None,
        };
        if let Some(w) = num.and_then(|n| self.text.cid_widths.get(&n)) {
            font.cid_widths = Some(Arc::clone(w));
            return Ok(());
        }
        self.text_cost(desc.0.get(b"W".as_slice()))?;
        let w = self.cid_widths(&desc);
        let bytes = (w.capacity() as u64).saturating_mul(24);
        let _held = self.ctx.xref.mem().charge(bytes)?;
        let w = Arc::new(CidWidths { w, _held });
        if let Some(n) = num {
            self.text.cid_widths.insert(n, Arc::clone(&w));
        }
        font.cid_widths = Some(w);
        Ok(())
    }

    /// The encoding and widths of a simple font (ISO 32000-1 9.6).
    fn simple(&mut self, dict: &Dict, font: &mut TextFont, cancel: &AtomicBool) -> Result<()> {
        let subtype = dict.name_entry(b"Subtype").unwrap_or_default();
        let base_font = dict.name_entry(b"BaseFont").unwrap_or_default();
        let descriptor = self.dict_entry(dict, b"FontDescriptor").unwrap_or_default();
        let flags = self.int_entry(&descriptor, b"Flags");

        let (base, differences) = match self.get_deref(dict, b"Encoding") {
            Object::Name(n) => (base_encoding(&n), Vec::new()),
            Object::Dict(e) => {
                let base = match self.get_deref(&e, b"BaseEncoding") {
                    Object::Name(n) => base_encoding(&n),
                    _ => None,
                };
                self.text_cost(e.0.get(b"Differences".as_slice()))?;
                (base, self.array_entry(&e, b"Differences"))
            }
            _ => (None, Vec::new()),
        };
        font.encoding = match base {
            Some(t) => t,
            None if subtype == b"TrueType" => base_encoding(b"WinAnsiEncoding").unwrap_or_default(),
            None => match self.builtin_encoding(&descriptor, cancel)? {
                Some(t) => t.table.clone(),
                None if base_font == b"Symbol" => {
                    let mut t = vec![String::new(); 256];
                    set_names(&mut t, &SYMBOL);
                    t
                }
                // Its glyphs are pictures: no code of it is known without /ToUnicode or names.
                None if base_font == b"ZapfDingbats" => vec![String::new(); 256],
                None if flags & FLAG_SYMBOLIC == 0 => {
                    base_encoding(b"StandardEncoding").unwrap_or_default()
                }
                None => vec![String::new(); 256],
            },
        };
        let mut code: i64 = -1;
        for o in &differences {
            self.text_cost(Some(o))?;
            match self.deref(o) {
                Object::Integer(i) => code = i,
                Object::Name(n) => {
                    let slot = usize::try_from(code).ok();
                    if let Some(slot) = slot.and_then(|c| font.encoding.get_mut(c)) {
                        slot.clear();
                        glyph_to_unicode(&n, slot);
                    }
                    code = code.saturating_add(1);
                }
                _ => {}
            }
        }

        // Widths are thousandths of an em, except in Type3, where /FontMatrix scales them.
        let mut scale = 0.001;
        if subtype == b"Type3"
            && let Some(m) = self.number_array(dict, b"FontMatrix")
            && let Some(&a) = m.first()
        {
            scale = a;
        }
        let missing = descriptor
            .0
            .get(b"MissingWidth".as_slice())
            .and_then(|o| self.number(o));
        if let Some(widths) = self.number_array(dict, b"Widths") {
            let first = self.int_entry(dict, b"FirstChar");
            font.advances = (0i64..256)
                .map(|c| {
                    let w = c
                        .checked_sub(first)
                        .and_then(|i| usize::try_from(i).ok())
                        .and_then(|i| widths.get(i).copied());
                    w.or(missing).unwrap_or(0.0) * scale
                })
                .collect();
            return Ok(());
        }
        // No /Widths: the standard 14 and their aliases, by the substitute face's advances.
        let face = self.face_advances(base_font, flags);
        let fallback = missing.map_or(DEFAULT_ADVANCE, |w| w * scale);
        font.advances = font
            .encoding
            .iter()
            .map(|s| {
                s.chars()
                    .next()
                    .and_then(|c| face.as_ref()?.get(&c))
                    .map_or(fallback, |w| w / 1000.0)
            })
            .collect();
        Ok(())
    }

    /// A Type3 glyph space has whatever unit `/FontMatrix` gives it, so its em is the height of
    /// `/FontBBox` through that matrix, or the widest advance when the box is empty.
    fn type3_em(&mut self, dict: &Dict, advances: &[f64]) -> f64 {
        let matrix = self.number_array(dict, b"FontMatrix");
        let scale = match matrix.as_deref() {
            Some(&[_, _, c, d, ..]) => c.hypot(d),
            _ => 0.001,
        };
        let height = match self.number_array(dict, b"FontBBox").as_deref() {
            Some(&[_, lly, _, ury]) => (ury - lly).abs() * scale,
            _ => 0.0,
        };
        let widest = advances.iter().fold(0.0, |m: f64, w| m.max(w.abs()));
        [height, widest]
            .into_iter()
            .find(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(1.0)
    }

    /// The encoding the embedded Type 1 or CFF program declares.
    fn builtin_encoding(
        &mut self,
        descriptor: &Dict,
        cancel: &AtomicBool,
    ) -> Result<Option<Arc<Builtin>>> {
        let (o, cff) = match (descriptor.find(b"FontFile"), descriptor.find(b"FontFile3")) {
            (Some(o), _) => (o, false),
            (None, Some(o)) => (o, true),
            (None, None) => return Ok(None),
        };
        // Streams are always indirect (ISO 32000-1 7.3.8).
        let Object::Ref(r) = o else {
            return Ok(None);
        };
        if let Some(t) = self.text.builtins.get(&r.num) {
            return Ok(t.clone());
        }
        let t = match self.read_builtin_encoding(o, cff, cancel)? {
            Some(table) => {
                let names: usize = table.iter().map(String::capacity).sum();
                let bytes = 256 * size_of::<String>() + names;
                let _held = self.ctx.xref.mem().charge(bytes as u64)?;
                Some(Arc::new(Builtin { table, _held }))
            }
            None => None,
        };
        self.text.builtins.insert(r.num, t.clone());
        Ok(t)
    }

    fn read_builtin_encoding(
        &mut self,
        o: &Object,
        cff: bool,
        cancel: &AtomicBool,
    ) -> Result<Option<Vec<String>>> {
        let Ok((Some(mut sd), _)) = self.ctx.xref.dereference_stream_dict(o) else {
            return Ok(None);
        };
        if cff && sd.dict.subtype() != Some(b"Type1C".as_slice()) {
            return Ok(None);
        }
        let limit = self.lim.font_program_bytes();
        let mem = self.ctx.xref.mem().clone();
        if let Err(e) = sd.decode_with_limit(limit, &mem, cancel) {
            // As in `render_font`: damage is a font without a program.
            seam("font program", e)?;
            return Ok(None);
        }
        // An unfiltered stream is not held to the limit by the decode.
        let Some(program) = sd.content.as_ref().filter(|c| c.len() as i64 <= limit) else {
            return Ok(None);
        };
        // The parsers copy at most the program, its indexes and 256 names of 127 bytes.
        let _held = mem.charge((program.len() as u64).saturating_mul(2))?;
        let names = if cff {
            cff_builtin_encoding(program)
        } else {
            t1_sections(program).map(|(clear, _)| t1_encoding(&clear))
        };
        // A scan that read no name (`dup 65/A put`) is no encoding: fall back as without one.
        let named = names.filter(|n| n.iter().any(|s| !s.is_empty()));
        Ok(named.map(|n| from_names(&n)))
    }

    /// Character to advance (thousandths of an em) of the face substituted for `base_font`.
    fn face_advances(&mut self, base_font: &[u8], flags: i64) -> Option<Arc<HashMap<char, f64>>> {
        let face = substitute_face(base_font, flags)?;
        if let Some(a) = self.text.faces.get(face) {
            return Some(Arc::clone(a));
        }
        let glyphs = substitute_glyphs(base_font, flags)?;
        let cff = cff_to_sfnt_named(
            substitute_program(base_font, flags)?,
            glyphs,
            substitute_widths(base_font, flags)?,
        )?;
        let mut out = HashMap::new();
        let mut text = String::new();
        for &(code, name) in glyphs {
            text.clear();
            glyph_to_unicode(name.as_bytes(), &mut text);
            if let (Some(c), Some(&w)) = (text.chars().next(), cff.advance.get(usize::from(code))) {
                out.entry(c).or_insert(w);
            }
        }
        let out = Arc::new(out);
        self.text.faces.insert(face, Arc::clone(&out));
        Some(out)
    }
}
