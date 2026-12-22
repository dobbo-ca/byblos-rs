//! TrueType programs embedded in a PDF, for the renderer that replaces the page.
//!
//! [`Font::parse`] refuses what x/image refuses, so that thumbnails stay the same, and with it
//! many of the subsets PDF writers embed: without `OS/2`, `cmap` or `post`, with tables out of
//! order or padding cut off. [`TrueType::parse`] reads only what an outline needs, and what can
//! give a code its glyph (ISO 32000-1 9.6.6.4). The outlines are those of the strict parser.
//!
//! Lenient is not silent: a glyph whose data is damaged or lies outside its table fails to load.

use super::{Buffer, Font, GlyphData, GlyphIndex, Segment, cmap, truetype, u16, u32};
use crate::text::glyph_to_unicode;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

/// The glyph names of the standard Macintosh order, which `post` refers to by index.
const MAC_GLYPHS: &str = ".notdef .null nonmarkingreturn
    space exclam quotedbl numbersign dollar percent ampersand quotesingle
    parenleft parenright asterisk plus comma hyphen period slash
    zero one two three four five six seven eight nine
    colon semicolon less equal greater question at
    A B C D E F G H I J K L M N O P Q R S T U V W X Y Z
    bracketleft backslash bracketright asciicircum underscore grave
    a b c d e f g h i j k l m n o p q r s t u v w x y z
    braceleft bar braceright asciitilde
    Adieresis Aring Ccedilla Eacute Ntilde Odieresis Udieresis aacute
    agrave acircumflex adieresis atilde aring ccedilla eacute egrave
    ecircumflex edieresis iacute igrave icircumflex idieresis ntilde oacute
    ograve ocircumflex odieresis otilde uacute ugrave ucircumflex udieresis
    dagger degree cent sterling section bullet paragraph germandbls
    registered copyright trademark acute dieresis notequal AE Oslash
    infinity plusminus lessequal greaterequal yen mu partialdiff summation
    product pi integral ordfeminine ordmasculine Omega ae oslash
    questiondown exclamdown logicalnot radical florin approxequal Delta guillemotleft
    guillemotright ellipsis nonbreakingspace Agrave Atilde Otilde OE oe
    endash emdash quotedblleft quotedblright quoteleft quoteright divide lozenge
    ydieresis Ydieresis fraction currency guilsinglleft guilsinglright fi fl
    daggerdbl periodcentered quotesinglbase quotedblbase perthousand Acircumflex Ecircumflex Aacute
    Edieresis Egrave Iacute Icircumflex Idieresis Igrave Oacute Ocircumflex
    apple Ograve Uacute Ucircumflex Ugrave dotlessi circumflex tilde
    macron breve dotaccent ring cedilla hungarumlaut ogonek caron
    Lslash lslash Scaron scaron Zcaron zcaron brokenbar Eth eth
    Yacute yacute Thorn thorn minus multiply onesuperior twosuperior threesuperior
    onehalf onequarter threequarters franc Gbreve gbreve Idotaccent Scedilla scedilla
    Cacute cacute Ccaron ccaron dcroat";

/// The codes of Mac OS Roman that MacRomanEncoding leaves out (ISO 32000-1 table 115).
const MAC_OS_ONLY: [u8; 15] = [
    0xad, 0xb0, 0xb2, 0xb3, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbd, 0xc3, 0xc5, 0xc6, 0xd7, 0xf0,
];

/// MacRomanEncoding (ISO 32000-1 annex D): the name of each code, empty where it has none.
pub(crate) fn mac_roman_names() -> [&'static str; 256] {
    let names: Vec<&str> = MAC_GLYPHS.split_whitespace().collect();
    std::array::from_fn(|code| match code {
        32..=126 => names[code - 29],
        0xca => "space",
        128.. if !MAC_OS_ONLY.contains(&(code as u8)) => names[code - 30],
        _ => "",
    })
}

/// The code of the glyph `name` in Mac OS Roman.
fn mac_code(name: &[u8]) -> Option<u8> {
    if name == b"Euro" {
        return Some(0xdb);
    }
    let i = MAC_GLYPHS
        .split_whitespace()
        .position(|n| n.as_bytes() == name)?;
    match i {
        3..=97 => u8::try_from(i + 29).ok(),
        98..=225 => u8::try_from(i + 30).ok(),
        _ => None,
    }
}

/// The one character of the BMP that the glyph `name` stands for.
fn character(name: &[u8]) -> Option<u16> {
    // A variant or a ligature: its own glyph, which only `post` can name.
    if name.contains(&b'.') || name.contains(&b'_') {
        return None;
    }
    let mut text = String::new();
    glyph_to_unicode(name, &mut text);
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => u16::try_from(u32::from(c)).ok(),
        _ => None,
    }
}

/// The big-endian `u16` at `i`.
fn at(t: &[u8], i: usize) -> Option<u16> {
    t.get(i..i.checked_add(2)?).map(u16)
}

/// The glyph of `code` in the `cmap` subtable `t`; 0 when it has none or the format is not read.
fn lookup(t: &[u8], code: u16) -> u16 {
    let index = usize::from(code);
    let found = match at(t, 0) {
        Some(0) if index < 256 => t.get(6 + index).map(|g| u16::from(*g)),
        Some(4) => format4(t, code),
        Some(6) => at(t, 6)
            .and_then(|first| code.checked_sub(first))
            .filter(|i| at(t, 8).is_some_and(|count| *i < count))
            .and_then(|i| at(t, 10 + 2 * usize::from(i))),
        _ => None,
    };
    found.unwrap_or(0)
}

fn format4(t: &[u8], code: u16) -> Option<u16> {
    let n = usize::from(at(t, 6)? / 2);
    let i = (0..n).find(|i| at(t, 14 + 2 * i).is_some_and(|end| code <= end))?;
    let start = at(t, 16 + 2 * n + 2 * i)?;
    let delta = at(t, 16 + 4 * n + 2 * i)?;
    let range = 16 + 6 * n + 2 * i;
    let offset = usize::from(at(t, range)?);
    let from_start = code.checked_sub(start)?;
    if offset == 0 {
        return Some(code.wrapping_add(delta));
    }
    match at(t, range + offset + 2 * usize::from(from_start))? {
        0 => None,
        glyph => Some(glyph.wrapping_add(delta)),
    }
}

/// Where each table of the program `src` is, as far as `src` goes. The first of a tag counts.
fn directory(src: &[u8]) -> Option<HashMap<[u8; 4], Range<usize>>> {
    let mut tables: HashMap<[u8; 4], Range<usize>> = HashMap::new();
    let records = src.get(12..)?.as_chunks::<16>().0;
    for r in records.iter().take(usize::from(at(src, 4)?)) {
        let start = u32(&r[8..]) as usize;
        let end = start.saturating_add(u32(&r[12..]) as usize);
        if start <= src.len() {
            let table = start..end.min(src.len());
            tables.entry([r[0], r[1], r[2], r[3]]).or_insert(table);
        }
    }
    Some(tables)
}

/// The `CFF ` table of the OpenType program `src`, and the units per em of its `head`, which a
/// program in a PDF may leave out.
pub(crate) fn cff_table(src: &[u8]) -> Option<(&[u8], Option<u16>)> {
    if !src.starts_with(b"OTTO") {
        return None;
    }
    let tables = directory(src)?;
    let cff = src.get(tables.get(b"CFF ")?.clone())?;
    let head = tables.get(b"head").and_then(|r| src.get(r.clone()));
    Some((cff, head.and_then(|head| at(head, 18))))
}

/// A TrueType program. The glyph data stays inside the program.
pub(crate) struct TrueType {
    font: Font,
    hmtx: Range<usize>,
    num_hmetrics: usize,
    post: Range<usize>,
    /// The `cmap` subtables (3, 1), (1, 0) and (3, 0), each from its start to the end of `cmap`.
    unicode: Option<Range<usize>>,
    mac: Option<Range<usize>>,
    symbol: Option<Range<usize>>,
}

/// The most work of one glyph, and the depth of its components.
const MAX_GLYPH_WORK: i64 = 1 << 16;
const MAX_DEPTH: i64 = 8;

impl TrueType {
    /// `None` for what is not a TrueType program and for one without the tables of an outline.
    pub(crate) fn parse(src: Vec<u8>) -> Option<TrueType> {
        if !matches!(u32(&src), 0x0001_0000 | 0x7472_7565) {
            return None;
        }
        let tables = directory(&src)?;
        let find = |tag: &[u8; 4]| tables.get(tag).cloned().unwrap_or(0..0);
        let table = |tag: &[u8; 4]| src.get(find(tag)).unwrap_or(&[]);

        let head = table(b"head");
        let units_per_em = at(head, 18).filter(|u| (1..=16384).contains(u))?;
        let size = match at(head, 50)? {
            0 => 2,
            1 => 4,
            _ => return None,
        };
        let glyphs = usize::from(at(table(b"maxp"), 4)?);
        let glyf = find(b"glyf");
        let loca = table(b"loca");
        let mut locations = Vec::new();
        // No more than `loca` has: the caller has charged for the program, not for `maxp`.
        locations
            .try_reserve_exact((glyphs + 1).min(loca.len() / size))
            .ok()?;
        for entry in loca.chunks_exact(size).take(glyphs + 1) {
            let v = if size == 2 {
                2 * usize::from(u16(entry))
            } else {
                u32(entry) as usize
            };
            // Outside the table: no glyph can be read there.
            let v = if v <= glyf.len() {
                u32::try_from(glyf.start + v).ok()?
            } else {
                u32::MAX
            };
            locations.push(v);
        }
        if locations.len() < 2 {
            return None;
        }

        let map = find(b"cmap");
        let bytes = table(b"cmap");
        let count = usize::from(at(bytes, 2).unwrap_or(0));
        let subtable = |platform: u16, encoding: u16| {
            let records = bytes.get(4..)?.as_chunks::<8>().0;
            let mut records = records.iter().take(count);
            let r = records.find(|r| u16(&r[..]) == platform && u16(&r[2..]) == encoding)?;
            let start = u32(&r[4..]) as usize;
            (start < map.len()).then(|| map.start + start..map.end)
        };
        Some(TrueType {
            hmtx: find(b"hmtx"),
            num_hmetrics: usize::from(at(table(b"hhea"), 34).unwrap_or(0)),
            post: find(b"post"),
            unicode: subtable(3, 1),
            mac: subtable(1, 0),
            symbol: subtable(3, 0),
            font: Font {
                hmtx_offset: 0,
                num_hmetrics: 0,
                units_per_em: i32::from(units_per_em),
                glyph_data: GlyphData {
                    locations,
                    skip_anchors: true,
                    ..GlyphData::default()
                },
                glyph_index: cmap::GlyphIndexer::Format0(Vec::new()),
                is_color_bitmap: false,
                is_postscript: false,
                src,
            },
        })
    }

    pub(crate) fn units_per_em(&self) -> i32 {
        self.font.units_per_em
    }

    fn table(&self, r: &Range<usize>) -> &[u8] {
        self.font.src.get(r.clone()).unwrap_or(&[])
    }

    fn lookup(&self, table: &Option<Range<usize>>, code: u16) -> u16 {
        table.as_ref().map_or(0, |r| lookup(self.table(r), code))
    }

    /// What [`Self::glyph_ids`] costs: each code can search each segment of a `cmap` subtable
    /// four times, and `post` is read once.
    pub(crate) fn encoding_work(&self) -> i64 {
        let tables = [&self.unicode, &self.mac, &self.symbol];
        let segments = tables
            .into_iter()
            .flatten()
            .map(|r| at(self.table(r), 6).map_or(0, i64::from))
            .sum::<i64>();
        1024 * segments + 2 * self.post.len() as i64
    }

    /// The glyph of each code, 0 where it has none. `names` are the glyph names the encoding gives,
    /// empty where it gives none. ISO 32000-1 9.6.6.4 looks up the names in a font that is not
    /// symbolic, and the codes themselves in one that is.
    ///
    /// Many writers mark a font symbolic and still name its glyphs, which that section does not
    /// settle. A name then counts in a Unicode subtable, before the code, and in `post`, after it.
    pub(crate) fn glyph_ids(&self, names: &[&[u8]; 256], symbolic: bool) -> [u16; 256] {
        let mut ids: [u16; 256] = std::array::from_fn(|code| {
            let name = names[code];
            let named = if name.is_empty() {
                0
            } else if self.unicode.is_some() {
                character(name).map_or(0, |c| self.lookup(&self.unicode, c))
            } else if !symbolic {
                mac_code(name).map_or(0, |c| self.lookup(&self.mac, c.into()))
            } else {
                0
            };
            if named != 0 || !symbolic {
                return named;
            }
            let code = code as u16;
            if self.symbol.is_none() {
                return self.lookup(&self.mac, code);
            }
            [0xf000, 0, 0xf100, 0xf200]
                .into_iter()
                .map(|high| self.lookup(&self.symbol, high + code))
                .find(|id| *id != 0)
                .unwrap_or(0)
        });
        let left = names.iter().zip(&ids);
        let left = left.filter(|(name, id)| **id == 0 && !name.is_empty());
        let left: HashSet<&[u8]> = left.map(|(name, _)| *name).collect();
        let found = self.by_post(left);
        for (id, name) in ids.iter_mut().zip(names) {
            if *id == 0 {
                *id = found.get(name).copied().unwrap_or(0);
            }
        }
        ids
    }

    /// The glyphs that `post` calls by the names `wanted`.
    fn by_post<'n>(&self, mut wanted: HashSet<&'n [u8]>) -> HashMap<&'n [u8], u16> {
        let mut out = HashMap::new();
        let post = self.table(&self.post);
        let Some(body) = post.get(32..) else {
            return out;
        };
        // The names by their index in the table: the standard ones first.
        let mut index: HashMap<u16, &[u8]> = HashMap::new();
        for (i, name) in (0u16..).zip(MAC_GLYPHS.split_whitespace()) {
            if let Some(name) = wanted.get(name.as_bytes()) {
                index.insert(i, *name);
            }
        }
        match u32(post) {
            0x0001_0000 => out.extend(index.into_iter().map(|(i, name)| (name, i))),
            0x0002_0000 => {
                let glyphs = 2 * usize::from(u16(body));
                let split = body.get(2..).and_then(|b| b.split_at_checked(glyphs));
                let Some((glyphs, mut strings)) = split else {
                    return out;
                };
                for i in 258..=u16::MAX {
                    let Some((len, rest)) = strings.split_first() else {
                        break;
                    };
                    let Some((name, rest)) = rest.split_at_checked(usize::from(*len)) else {
                        break;
                    };
                    if let Some(name) = wanted.take(name) {
                        index.insert(i, name);
                    }
                    strings = rest;
                }
                for (id, i) in (0u16..=u16::MAX).zip(glyphs.as_chunks::<2>().0) {
                    if let Some(name) = index.get(&u16::from_be_bytes(*i)) {
                        out.entry(*name).or_insert(id);
                    }
                }
            }
            // 3.0 has no names.
            _ => {}
        }
        out
    }

    /// The work of drawing the glyph `id`, counted before any of it is done, and its origin: the x
    /// where its left side bearing starts, which goes on the text position. `None` when it is
    /// damaged, too large, or placed in a way that is not read.
    pub(crate) fn measure(&self, id: u16) -> Option<(i64, i32)> {
        let mut left = MAX_GLYPH_WORK;
        let origin = self.measure_part(id, 0, &mut left)?;
        Some((MAX_GLYPH_WORK - left, origin))
    }

    fn measure_part(&self, id: u16, depth: i64, left: &mut i64) -> Option<i32> {
        let (data, _, _) = self.font.view_glyph_data(GlyphIndex(id)).ok()?;
        if data.is_empty() {
            spend(left, 1)?;
            return Some(0);
        }
        let contours = at(data, 0)? as i16;
        let mut origin = self.origin(id, at(data, 2)? as i16);
        if let Ok(contours) = usize::try_from(contours) {
            let last = match contours.checked_sub(1) {
                Some(i) => i64::from(at(data, 10 + 2 * i)?),
                None => 0,
            };
            // Every level moves the points of the levels below.
            spend(left, (last + contours as i64 + 1) * (depth + 1))?;
            return Some(origin);
        }
        if depth == MAX_DEPTH {
            return None;
        }
        let mut pos = 10;
        loop {
            spend(left, 1)?;
            let (flags, component) = (at(data, pos)?, at(data, pos + 2)?);
            let scale = match flags & 0x00c8 {
                0 => 0,
                0x0008 => 2,
                0x0040 => 4,
                0x0080 => 8,
                _ => return None,
            };
            // The offset is in the scaled units of the component, which the loader does not do.
            if flags & 0x0800 != 0 && scale != 0 {
                return None;
            }
            let inner = self.measure_part(component, depth + 1, left)?;
            // USE_MY_METRICS.
            if flags & 0x0200 != 0 {
                origin = inner;
            }
            // MORE_COMPONENTS.
            if flags & 0x0020 == 0 {
                return Some(origin);
            }
            pos += 4 + if flags & 1 != 0 { 4 } else { 2 } + scale;
        }
    }

    /// The least x of the glyph less its left side bearing, 0 when `hmtx` does not have it.
    fn origin(&self, id: u16, x_min: i16) -> i32 {
        let (id, n) = (usize::from(id), self.num_hmetrics);
        let pos = if id < n {
            4 * id + 2
        } else {
            4 * n + 2 * (id - n)
        };
        match at(self.table(&self.hmtx), pos) {
            Some(bearing) if n > 0 => i32::from(x_min) - i32::from(bearing as i16),
            _ => 0,
        }
    }

    /// The outline of `id` in font units, y up and not moved to its origin, for a glyph that
    /// [`Self::measure`] has passed.
    pub(crate) fn outline<'b>(&self, b: &'b mut Buffer, id: u16) -> super::Result<&'b [Segment]> {
        b.segs.v.clear();
        truetype::load_glyf(&self.font, b, GlyphIndex(id), 0, 0)?;
        Ok(&b.segs.v)
    }
}

/// Takes `n` from the work `left`.
fn spend(left: &mut i64, n: i64) -> Option<()> {
    *left -= n;
    (*left >= 0).then_some(())
}

#[cfg(test)]
pub(crate) mod tests;
