//! Text extraction (not a Go file): [`extract_text`] gives the words of every page, in content
//! stream order. It rests on the font decoding of [`crate::pdfdoc::TextFont`], the `/ToUnicode`
//! CMap ([`cmap`]) and glyph names to Unicode (Adobe Glyph List specification section 2).
//! `glyphlist.txt` is Adobe's (BSD 3-Clause, see NOTICE).

pub mod cmap;

use crate::content::{self, Env, TextShow, XObject};
use crate::error::{Error, Result};
use crate::inspect::{self, Severity, default_walk_cap};
use crate::limits::{self, Limits, check_cancel};
use crate::pdfdoc::{self, Doc, DocEnv, Rect, TextFont};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock};

/// The most output of one call, all pages together.
const MAX_TEXT_BYTES: usize = 32 << 20;

/// A gap along the baseline over this many ems starts a new word.
const WORD_GAP: f64 = 0.15;

/// A step off the baseline, or back along it, over this many ems starts a new line.
const LINE_STEP: f64 = 0.5;

/// What a line can end in to be joined with the next.
const HYPHENS: [char; 5] = ['-', '\u{2010}', '\u{fe63}', '\u{ff0d}', '\u{ad}'];

/// The text of one page.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PageText {
    /// Words separated by one space and lines by `\n`; ends with `\n` unless empty, and never
    /// holds a form feed.
    pub text: String,
    /// Codes shown that have no known Unicode value (nothing is emitted for them), plus one
    /// for each of: an annotation appearance that could not be read to its end; a content
    /// stream that failed its integrity check (dropped, cut short, or only its checksum wrong);
    /// a `Do` in the page's content, or in its appearances, that did not resolve.
    pub unmapped: u64,
    /// The page could not be decoded ([`inspect::inspect`] gives it an Error diagnostic), so
    /// `text` is empty, even when the damage (a syntax error in the content, a default walk
    /// cap) comes after readable text. False for a blank page.
    pub skipped: bool,
}

/// The text of every page of `data`, one entry each. Text drawn by forms, by annotation
/// appearances and in the invisible rendering mode is included; glyphs that start outside the
/// MediaBox are not. A line ending in a hyphen loses it and runs on into the next. A page that
/// cannot be decoded does not fail the call: its entry has [`PageText::skipped`] set.
///
/// # Errors
/// As [`inspect::inspect`]; [`Error::Limit`] `operands` when a text operator had more than
/// `Limits::max_operands` operands, and `text-bytes` when the text of all pages would pass
/// 32 MiB, and `text-work` when reading fonts, annotations and codes would pass a fixed amount
/// of work, besides the caps of the content walk and the stream decodes. `max_text_shows` does
/// not apply.
pub fn extract_text(data: &[u8], limits: &Limits, cancel: &AtomicBool) -> Result<Vec<PageText>> {
    let info = inspect::inspect(data, limits, cancel)?;
    // A recording cut at `max_text_shows` would be truncated text; the retained-bytes and
    // alloc caps bound it.
    let mut lim = *limits;
    lim.max_text_shows = i64::MAX;
    // ponytail: parses twice; share one Doc if the profile says so
    let mut doc = pdfdoc::open_budgeted(data, &lim, cancel)?;
    let mut held = doc.ctx.xref.mem().charge(0)?;
    // `info` was charged to a ledger that is gone: keep only what the second pass needs.
    let mut skip = Vec::new();
    skip.try_reserve_exact(info.pages.len())?;
    skip.extend(info.pages.iter().map(|pi| {
        let failed = pi.diagnostics.iter().any(|d| d.severity == Severity::Error);
        (pi.index, failed)
    }));
    drop(info);
    let mut out = Vec::new();
    let record = size_of::<PageText>() + size_of::<(usize, bool)>();
    held.grow_by((skip.len() as u64).saturating_mul(record as u64))?;
    out.try_reserve_exact(skip.len())?;
    let mut used = 0;
    for &(index, failed) in &skip {
        check_cancel(cancel)?;
        if failed {
            out.push(PageText {
                skipped: true,
                ..PageText::default()
            });
            continue;
        }
        let page = page_text(&mut doc, index, MAX_TEXT_BYTES - used, cancel)?;
        used += page.text.len();
        held.grow_by(page.text.len() as u64)?;
        out.push(page);
    }
    Ok(out)
}

/// The text of page `n`, at most `room` bytes of it.
pub(crate) fn page_text(
    doc: &mut Doc,
    n: usize,
    room: usize,
    cancel: &AtomicBool,
) -> Result<PageText> {
    let lim = *doc.limits();
    let p = doc.page(n)?;
    let env = TextEnv::new(doc, cancel)?;
    let mut words = Words::new(p.media_box, room, &env)?;
    words.page.unmapped = u64::from(p.content_recovered);

    let (scan, res) = content::walk(cancel, &Arc::new(p.content), p.scope, &env, &lim);
    env.check()?;
    res?;
    words.page.unmapped += u64::from(!scan.unresolved.is_empty());
    words.shows(&scan, &env)?;

    let (draws, scope) = env.env.with(|d| d.appearance_content(n, cancel))?;
    // A form over a stream cap resolves to nothing there and is only in `Doc::err`.
    env.check()?;
    if !draws.is_empty() {
        words.hard_break();
    }
    // A walk for each appearance (a line of `draws`), so that damage in one ends only that one;
    // the form cap is on their sum.
    let mut forms = 0;
    for draw in draws.split(|&b| b == b'\n').filter(|d| !d.is_empty()) {
        let (scan, res) = content::walk(cancel, &Arc::new(draw.to_vec()), scope, &env, &lim);
        env.check()?;
        forms += scan.forms;
        let res = res.and(limits::check(
            "form-invocations",
            forms,
            lim.form_invocations(),
        ));
        match res {
            Ok(()) => {}
            Err(e @ (Error::Alloc { .. } | Error::OutOfMemory | Error::Cancelled)) => {
                return Err(e);
            }
            Err(e) if e.is_limit() && !default_walk_cap(&e, &lim) => return Err(e),
            // Damage in an appearance is not the page's: keep what was read, and say so.
            Err(_) => words.page.unmapped += 1,
        }
        words.page.unmapped += u64::from(!scan.unresolved.is_empty());
        words.shows(&scan, &env)?;
        if forms > lim.form_invocations() {
            break;
        }
    }
    env.env.with(Doc::end_page);
    Ok(words.finish())
}

/// The walk's environment: a [`DocEnv`] that keeps the fonts the page's `Tf`s named, which
/// give the walk its advances and the decoder its text.
struct TextEnv<'a> {
    env: DocEnv<'a>,
    fonts: RefCell<HashMap<i64, Arc<TextFont>>>,
    /// The id already resolved for a (scope, name), so that a direct font dictionary is read
    /// once per scope.
    /// `None` when the name is not a font, so that it is not looked at again.
    names: RefCell<HashMap<(i64, Vec<u8>), Option<i64>>>,
    /// The ledger charge of `names`.
    held: RefCell<pdf::Held>,
    cancel: &'a AtomicBool,
    /// The first error of a lookup, which the walk has no way to return.
    failed: RefCell<Option<Error>>,
}

impl<'a> TextEnv<'a> {
    fn new(doc: &'a mut Doc, cancel: &'a AtomicBool) -> Result<TextEnv<'a>> {
        let held = doc.ctx.xref.mem().charge(0)?;
        Ok(TextEnv {
            env: DocEnv::new(doc),
            fonts: RefCell::default(),
            names: RefCell::default(),
            held: RefCell::new(held),
            cancel,
            failed: RefCell::default(),
        })
    }

    /// Fails with what a lookup of the last walk could not report.
    fn check(&self) -> Result<()> {
        if let Some(e) = self.failed.borrow_mut().take() {
            return Err(e);
        }
        self.env
            .with(|d| d.err().map_or(Ok(()), |e| Err(e.clone())))
    }

    /// Checks the cancel flag and charges the decoding of one code of `font`.
    fn charge(&self, font: &TextFont) -> Result<()> {
        check_cancel(self.cancel)?;
        self.env.with(|d| d.text_charge(font.code_work()))
    }

    fn resolve(&self, scope: i64, name: &[u8]) -> Result<Option<i64>> {
        // Past an error the call fails: do not read more.
        if self.failed.borrow().is_some() {
            return Ok(None);
        }
        let key = (scope, name.to_vec());
        if let Some(&id) = self.names.borrow().get(&key) {
            return Ok(id);
        }
        let found = self.env.with(|d| d.text_font(scope, name, self.cancel))?;
        self.held.borrow_mut().grow_by(64 + name.len() as u64)?;
        let id = found.map(|(id, font)| {
            self.fonts.borrow_mut().insert(id, font);
            id
        });
        self.names.borrow_mut().insert(key, id);
        Ok(id)
    }
}

impl Env for TextEnv<'_> {
    fn xobject(&self, scope: i64, name: &[u8]) -> Option<XObject> {
        self.env.xobject(scope, name)
    }

    fn ext_gstate_opaque(&self, scope: i64, name: &[u8]) -> bool {
        self.env.ext_gstate_opaque(scope, name)
    }

    fn font(&self, scope: i64, name: &[u8]) -> Option<i64> {
        self.resolve(scope, name).unwrap_or_else(|e| {
            self.failed.borrow_mut().get_or_insert(e);
            None
        })
    }

    fn advance(&self, font_id: i64, bytes: &[u8], size: f64, char_sp: f64, word_sp: f64) -> f64 {
        let fonts = self.fonts.borrow();
        let Some(font) = fonts.get(&font_id) else {
            return 0.0;
        };
        let mut rest = bytes;
        let mut sum = 0.0;
        while let Some((code, n)) = font.next_code(rest) {
            if let Err(e) = self.charge(font) {
                self.failed.borrow_mut().get_or_insert(e);
                break;
            }
            sum += glyph_advance(font, code, n, size, char_sp, word_sp).1;
            rest = rest.get(n..).unwrap_or_default();
        }
        sum
    }
}

/// The width of one glyph and the distance to the next one's origin, in unscaled text space
/// (ISO 32000-1 9.4.4). `Tw` applies to the single-byte code 32 only.
fn glyph_advance(
    font: &TextFont,
    code: u32,
    len: usize,
    size: f64,
    char_sp: f64,
    word_sp: f64,
) -> (f64, f64) {
    let width = font.advance(code) * size;
    let space = if len == 1 && code == 32 { word_sp } else { 0.0 };
    (width, width + char_sp + space)
}

/// Joins the glyphs of one page into words and lines by where they sit.
struct Words {
    page: PageText,
    media: Rect,
    /// The most bytes `page.text` may hold.
    room: usize,
    /// The ledger charge of `page.text`.
    held: pdf::Held,
    /// Where the last glyph ended, in default user space, and its em.
    end: Option<(f64, f64, f64)>,
    /// A word or a line break is due before the next character.
    space: bool,
    line: bool,
}

impl Words {
    fn new(media: Rect, room: usize, env: &TextEnv) -> Result<Words> {
        Ok(Words {
            page: PageText::default(),
            media,
            room,
            held: env.env.with(|d| d.ctx.xref.mem().charge(0))?,
            end: None,
            space: false,
            line: false,
        })
    }

    /// Adds the strings of `scan`, in paint order.
    fn shows(&mut self, scan: &content::Scan, env: &TextEnv) -> Result<()> {
        if scan.truncated_text {
            let max = env.env.with(|d| d.limits().operands());
            return Err(Error::Limit {
                name: "operands",
                got: max.saturating_add(1),
                max,
            });
        }
        let fonts = env.fonts.borrow();
        for t in &scan.text_shows {
            check_cancel(env.cancel)?;
            self.show(t, fonts.get(&t.font_id).map(Arc::as_ref), env)?;
        }
        Ok(())
    }

    fn show(&mut self, t: &TextShow, font: Option<&TextFont>, env: &TextEnv) -> Result<()> {
        let m = &t.trm;
        let mut rest = t.raw.as_bytes();
        let Some(font) = font else {
            if self.inside(m.apply(0.0, t.rise)) {
                self.page.unmapped = self.page.unmapped.saturating_add(rest.len() as u64);
            }
            return Ok(());
        };
        let [a, b, c, d, ..] = m.0;
        // The direction the text runs in, and the height of an em, in default user space.
        let sign = if t.size * t.hscale < 0.0 { -1.0 } else { 1.0 };
        let len = a.hypot(b);
        let dir = if len > 0.0 {
            (sign * a / len, sign * b / len)
        } else {
            (sign, 0.0)
        };
        let em = t.size.abs() * c.hypot(d) * font.em();
        let mut x = 0.0;
        let mut unicode = String::new();
        while let Some((code, n)) = font.next_code(rest) {
            env.charge(font)?;
            rest = rest.get(n..).unwrap_or_default();
            let (width, step) =
                glyph_advance(font, code, n, t.size, t.char_spacing, t.word_spacing);
            let at = m.apply(x, t.rise);
            let end = m.apply(x + width * t.hscale, t.rise);
            x += step * t.hscale;
            if !self.inside(at) {
                continue;
            }
            unicode.clear();
            if !font.unicode(code, &mut unicode) {
                self.page.unmapped = self.page.unmapped.saturating_add(1);
            }
            self.glyph(at, end, dir, em, &unicode)?;
        }
        Ok(())
    }

    fn inside(&self, (x, y): (f64, f64)) -> bool {
        let m = &self.media;
        (m.llx.min(m.urx)..=m.llx.max(m.urx)).contains(&x)
            && (m.lly.min(m.ury)..=m.lly.max(m.ury)).contains(&y)
    }

    /// Adds one glyph drawn from `at` to `end`, whose text is `s` (empty when unknown).
    fn glyph(
        &mut self,
        at: (f64, f64),
        end: (f64, f64),
        dir: (f64, f64),
        em: f64,
        s: &str,
    ) -> Result<()> {
        if let Some((x, y, last_em)) = self.end {
            let (dx, dy) = (at.0 - x, at.1 - y);
            let along = dx * dir.0 + dy * dir.1;
            let off = (dx * dir.1 - dy * dir.0).abs();
            // Off the baseline, the larger glyph decides: a superscript is on the same line.
            if off > LINE_STEP * em.max(last_em) || along < -LINE_STEP * em {
                self.line = true;
            } else if along > WORD_GAP * em {
                self.space = true;
            }
        }
        self.end = Some((end.0, end.1, em));
        let before = self.page.text.len();
        for c in s.chars() {
            if c.is_whitespace() {
                self.space = true;
                continue;
            }
            if c.is_control() {
                continue;
            }
            // The character and a separator before it; no expansion below is longer than
            // the ligature it replaces.
            self.page.text.try_reserve(c.len_utf8() + 1)?;
            self.separate();
            match c {
                '\u{fb00}' => self.page.text.push_str("ff"),
                '\u{fb01}' => self.page.text.push_str("fi"),
                '\u{fb02}' => self.page.text.push_str("fl"),
                '\u{fb03}' => self.page.text.push_str("ffi"),
                '\u{fb04}' => self.page.text.push_str("ffl"),
                '\u{fb05}' | '\u{fb06}' => self.page.text.push_str("st"),
                c => self.page.text.push(c),
            }
            // One byte is left for the final newline.
            if self.page.text.len() >= self.room {
                let used = MAX_TEXT_BYTES - self.room;
                return Err(Error::Limit {
                    name: "text-bytes",
                    got: used.saturating_add(self.page.text.len() + 1) as i64,
                    max: MAX_TEXT_BYTES as i64,
                });
            }
        }
        let grown = self.page.text.len().saturating_sub(before);
        self.held.grow_by(grown as u64)?;
        Ok(())
    }

    /// Writes the break that is due.
    fn separate(&mut self) {
        let text = &mut self.page.text;
        if !text.is_empty() && !text.ends_with('\n') {
            if self.line {
                if text.ends_with(HYPHENS) {
                    text.pop();
                } else {
                    text.push('\n');
                }
            } else if self.space {
                text.push(' ');
            }
        }
        self.line = false;
        self.space = false;
    }

    /// Ends the line, without joining a hyphen.
    fn hard_break(&mut self) {
        if !self.page.text.is_empty() && !self.page.text.ends_with('\n') {
            self.page.text.push('\n');
        }
        self.end = None;
        self.space = false;
        self.line = false;
    }

    fn finish(mut self) -> PageText {
        self.hard_break();
        self.page
    }
}

/// The longest name a PDF may use (ISO 32000-1 annex C).
const MAX_GLYPH_NAME: usize = 127;

fn glyph_list() -> &'static HashMap<&'static str, &'static str> {
    static LIST: OnceLock<HashMap<&str, &str>> = OnceLock::new();
    LIST.get_or_init(|| {
        include_str!("glyphlist.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| l.split_once(';'))
            .collect()
    })
}

/// A scalar value written as upper-case hexadecimal digits.
fn hex_char(s: &str) -> Option<char> {
    if !s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')) {
        return None;
    }
    char::from_u32(u32::from_str_radix(s, 16).ok()?)
}

fn component(part: &str, out: &mut String) {
    if let Some(values) = glyph_list().get(part) {
        out.extend(values.split_whitespace().filter_map(hex_char));
        return;
    }
    if let Some(hex) = part.strip_prefix("uni")
        && !hex.is_empty()
        && hex.len().is_multiple_of(4)
    {
        let chars: Option<String> = (0..hex.len())
            .step_by(4)
            .map(|i| hex.get(i..i + 4).and_then(hex_char))
            .collect();
        if let Some(chars) = chars {
            out.push_str(&chars);
            return;
        }
    }
    if let Some(hex) = part.strip_prefix('u')
        && (4..=6).contains(&hex.len())
    {
        out.extend(hex_char(hex));
    }
}

/// Appends the text of the glyph called `name`: a `.suffix` is dropped, `_` joins ligature
/// parts, and each part is looked up in the glyph list or read as `uniXXXX` or `uXXXXXX`.
/// False, with `out` unchanged, when nothing is known.
pub fn glyph_to_unicode(name: &[u8], out: &mut String) -> bool {
    if name.len() > MAX_GLYPH_NAME {
        return false;
    }
    let Ok(name) = std::str::from_utf8(name) else {
        return false;
    };
    let before = out.len();
    let stem = name.split('.').next().unwrap_or_default();
    for part in stem.split('_') {
        component(part, out);
    }
    out.len() > before
}

#[cfg(test)]
mod tests {
    use super::glyph_to_unicode;

    #[test]
    fn glyph_names() {
        for (name, want) in [
            ("A", "A"),
            ("afii10017", "\u{410}"),
            ("Tcommaaccent", "\u{162}"),
            ("dalethatafpatah", "\u{5d3}\u{5b2}"),
            ("uni00410042", "AB"),
            ("u1F600", "\u{1f600}"),
            ("a.sc", "a"),
            ("f_f_i", "ffi"),
            (".notdef", ""),
            ("uniD800", ""),
            ("g42", ""),
        ] {
            let mut out = String::new();
            let known = glyph_to_unicode(name.as_bytes(), &mut out);
            assert_eq!((out.as_str(), known), (want, !want.is_empty()), "{name}");
        }
    }
}
