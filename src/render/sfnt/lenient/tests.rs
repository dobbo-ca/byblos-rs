//! Every font but Go Regular is built here.

use super::*;
use crate::limits::Limits;
use crate::render::sfnt::SegmentOp;

fn be16(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&(v as u16).to_be_bytes());
}

fn words(values: &[i16]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_be_bytes()).collect()
}

/// A glyph of straight contours; its box starts at x 0.
pub(crate) fn glyph(contours: &[&[(i16, i16)]]) -> Vec<u8> {
    let mut out = words(&[contours.len() as i16, 0, 0, 0, 0]);
    let mut end = 0;
    for c in contours {
        end += c.len();
        be16(&mut out, end - 1);
    }
    be16(&mut out, 0);
    let points: Vec<(i16, i16)> = contours.concat();
    // On the curve, with a word for each coordinate.
    out.resize(out.len() + points.len(), 1);
    let mut last = (0, 0);
    for p in &points {
        out.extend(words(&[p.0 - last.0]));
        last.0 = p.0;
    }
    for p in &points {
        out.extend(words(&[p.1 - last.1]));
        last.1 = p.1;
    }
    out.resize(out.len().next_multiple_of(2), 0);
    out
}

#[test]
fn an_off_curve_anchor_draws_nothing() {
    let square: &[(i16, i16)] = &[(0, 0), (0, 500), (500, 500), (500, 0)];
    let anchor: &[(i16, i16)] = &[(900, 900)];
    let mut first = glyph(&[anchor, square]);
    let mut last = glyph(&[square, anchor]);
    // The flags follow the header, two ends and the length of the instructions.
    first[16] = 0;
    last[16 + 4] = 0;
    let font = parse(&[first, last, compound(0, &[(0, 1), (0, 2)])], &[]);
    let mut b = Buffer::new(&Limits::default());
    for (id, contours) in [(1, 1), (2, 1), (3, 2)] {
        let segments = font.outline(&mut b, id).unwrap();
        let moves = segments.iter().filter(|s| s.op == SegmentOp::MoveTo);
        assert_eq!(moves.count(), contours, "{id}");
        assert_eq!(segments.len(), 5 * contours, "{id}");
    }
}

/// A rectangle 500 high.
pub(crate) fn rect(w: i16) -> Vec<u8> {
    glyph(&[&[(0, 0), (0, 500), (w, 500), (w, 0)]])
}

/// A compound glyph of components without a transform: the flags besides, and the glyph.
fn compound(x_min: i16, parts: &[(u16, u16)]) -> Vec<u8> {
    let mut out = words(&[-1, x_min, 0, 0, 0]);
    for (i, (flags, glyph)) in parts.iter().enumerate() {
        // Words, which are an offset.
        let more = if i + 1 < parts.len() { 0x20 } else { 0 };
        be16(&mut out, usize::from(flags | more | 3));
        be16(&mut out, usize::from(*glyph));
        out.extend(words(&[10, 20]));
    }
    out
}

/// A `cmap` of the subtables platform, encoding, data.
pub(crate) fn cmap(subtables: &[(u16, u16, Vec<u8>)]) -> Vec<u8> {
    let mut out = vec![0, 0];
    be16(&mut out, subtables.len());
    let mut start = 4 + 8 * subtables.len();
    for (platform, encoding, data) in subtables {
        be16(&mut out, usize::from(*platform));
        be16(&mut out, usize::from(*encoding));
        out.extend_from_slice(&(start as u32).to_be_bytes());
        start += data.len();
    }
    for (_, _, data) in subtables {
        out.extend_from_slice(data);
    }
    out
}

/// Format 0 with the glyph of each of `codes`.
pub(crate) fn format0(codes: &[(u8, u8)]) -> Vec<u8> {
    let mut out = vec![0; 262];
    out[2..4].copy_from_slice(&262u16.to_be_bytes());
    for &(code, glyph) in codes {
        out[6 + usize::from(code)] = glyph;
    }
    out
}

/// Format 4 with a segment for each of `codes`, which ascend.
pub(crate) fn format4(codes: &[(u16, u16)]) -> Vec<u8> {
    let mut codes = codes.to_vec();
    codes.push((0xffff, 0));
    let n = codes.len();
    let mut out = Vec::new();
    for v in [4, 16 + 8 * n, 0, 2 * n, 0, 0, 0] {
        be16(&mut out, v);
    }
    for &(code, _) in &codes {
        be16(&mut out, usize::from(code));
    }
    be16(&mut out, 0);
    for &(code, _) in &codes {
        be16(&mut out, usize::from(code));
    }
    for &(code, glyph) in &codes {
        be16(&mut out, usize::from(glyph.wrapping_sub(code)));
    }
    out.resize(out.len() + 2 * n, 0);
    out
}

/// Version 2.0 of `post` with names of its own for the glyphs from 1.
pub(crate) fn post(names: &[&str]) -> Vec<u8> {
    let mut out = vec![0, 2, 0, 0];
    out.resize(32, 0);
    be16(&mut out, names.len() + 1);
    be16(&mut out, 0);
    for i in 0..names.len() {
        be16(&mut out, 258 + i);
    }
    for name in names {
        out.push(name.len() as u8);
        out.extend_from_slice(name.as_bytes());
    }
    out
}

/// A TrueType program of 1000 units per em with `glyphs` from 1 and the tables `extra`. As the
/// strict parser would refuse it, the tables are out of order, unaligned, and some are missing.
pub(crate) fn truetype(glyphs: &[Vec<u8>], extra: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&1000u16.to_be_bytes());
    let mut maxp = vec![0, 1, 0, 0];
    be16(&mut maxp, glyphs.len() + 1);
    // Glyph 0 is empty.
    let mut loca = vec![0; 4];
    let mut glyf = Vec::new();
    for g in glyphs {
        glyf.extend_from_slice(g);
        be16(&mut loca, glyf.len() / 2);
    }
    let mut tables = vec![
        (b"maxp", maxp),
        (b"loca", loca),
        (b"head", head),
        (b"glyf", glyf),
    ];
    tables.extend_from_slice(extra);

    let mut out = vec![0, 1, 0, 0];
    be16(&mut out, tables.len());
    out.resize(12, 0);
    let mut start = 12 + 16 * tables.len() + 1;
    for (tag, data) in &tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(start as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        start += data.len();
    }
    out.push(0);
    for (_, data) in &tables {
        out.extend_from_slice(data);
    }
    out
}

fn parse(glyphs: &[Vec<u8>], extra: &[(&[u8; 4], Vec<u8>)]) -> TrueType {
    TrueType::parse(truetype(glyphs, extra)).expect("a font")
}

/// The glyphs of `codes` in a font with the tables `extra`.
fn ids(
    extra: &[(&[u8; 4], Vec<u8>)],
    names: &[(u8, &'static str)],
    symbolic: bool,
    codes: &[u8],
) -> Vec<u16> {
    let mut all: [&[u8]; 256] = [b""; 256];
    for &(code, name) in names {
        all[usize::from(code)] = name.as_bytes();
    }
    let ids = parse(&[], extra).glyph_ids(&all, symbolic);
    codes.iter().map(|c| ids[usize::from(*c)]).collect()
}

const NAMES: [(u8, &str); 4] = [
    (65, "A"),
    (0xc4, "Adieresis"),
    (0x93, "quotedblleft"),
    (7, "f_i"),
];
const CODES: [u8; 4] = [65, 0xc4, 0x93, 7];

#[test]
fn mac_roman() {
    let names = mac_roman_names();
    for (code, name) in [
        (32, "space"),
        (39, "quotesingle"),
        (126, "asciitilde"),
        (127, ""),
        (128, "Adieresis"),
        (0xa0, "dagger"),
        (0xad, ""),
        (0xca, "space"),
        (0xd2, "quotedblleft"),
        (0xdb, "currency"),
        (0xff, "caron"),
    ] {
        assert_eq!(names[code], name, "{code}");
    }
    // Each code is that of the character the strict parser has for the name.
    for (code, name) in (0..=255).zip(names) {
        if !matches!(name, "" | "space" | "currency") {
            assert_eq!(mac_code(name.as_bytes()), Some(code), "{name}");
            let rune = u32::from(cmap::mac_roman_decode(code));
            assert_eq!(character(name.as_bytes()).map(u32::from), Some(rune));
        }
    }
    assert_eq!(mac_code(b"notequal"), Some(0xad));
    assert_eq!(mac_code(b"Euro"), Some(0xdb));
    assert_eq!(mac_code(b"Gbreve"), None);
}

#[test]
fn names_find_glyphs_by_unicode_then_mac_then_post() {
    let unicode = format4(&[(0x41, 1), (0xc4, 2), (0x201c, 3)]);
    let mac = format0(&[(65, 4), (0x80, 5), (0xd2, 6)]);
    let names = post(&["x", "f_i", "A"]);
    let both = [(3, 1, unicode), (1, 0, mac.clone())];
    let tables = [(b"cmap", cmap(&both)), (b"post", names.clone())];
    assert_eq!(ids(&tables, &NAMES, false, &CODES), [1, 2, 3, 2]);
    let tables = [(b"cmap", cmap(&[(1, 0, mac)])), (b"post", names.clone())];
    assert_eq!(ids(&tables, &NAMES, false, &CODES), [4, 5, 6, 2]);
    let tables = [(b"post", names)];
    assert_eq!(ids(&tables, &NAMES, false, &CODES), [3, 0, 0, 2]);

    // Version 1.0 has the standard order and no names of its own.
    let mut standard = vec![0; 32];
    standard[1] = 1;
    let tables = [(b"post", standard)];
    assert_eq!(ids(&tables, &NAMES, false, &CODES), [36, 98, 180, 0]);
}

#[test]
fn a_symbolic_font_takes_the_codes() {
    // In each of the four ranges.
    for high in [0xf000, 0, 0xf100, 0xf200] {
        let symbol = format4(&[(high + 0x41, 1), (high + 0x93, 2)]);
        // The Macintosh subtable is for a font without the other.
        let subtables = [(1, 0, format0(&[(7, 9)])), (3, 0, symbol)];
        let tables = [(b"cmap", cmap(&subtables))];
        assert_eq!(ids(&tables, &[], true, &CODES), [1, 0, 2, 0], "{high:x}");
    }
    let mac = format0(&[(65, 1), (0xc4, 2)]);
    let tables = [(b"cmap", cmap(&[(1, 0, mac)]))];
    assert_eq!(ids(&tables, &[], true, &CODES), [1, 2, 0, 0]);
    // The names do not go through the Macintosh codes here.
    assert_eq!(ids(&tables, &NAMES, true, &CODES), [1, 2, 0, 0]);

    // Names count in a Unicode subtable first, and in `post` last.
    let subtables = [
        (1, 0, format0(&[(0x93, 1), (65, 2)])),
        (3, 1, format4(&[(0x201c, 3)])),
    ];
    let tables = [
        (b"cmap", cmap(&subtables)),
        (b"post", post(&["A", "x", "x", "f_i"])),
    ];
    assert_eq!(ids(&tables, &NAMES, true, &CODES), [2, 0, 3, 4]);
    assert_eq!(ids(&tables, &[], true, &CODES), [2, 0, 1, 0]);
}

#[test]
fn cmap_formats() {
    // One segment 65..=67 that goes through the glyph array, with a delta that a 0 does not get.
    let mut t = Vec::new();
    let header = [4, 38, 0, 4, 0, 0, 0];
    let segments = [67, 0xffff, 0, 65, 0xffff, 5, 1, 4, 0];
    for v in header.into_iter().chain(segments).chain([1, 0, 2]) {
        be16(&mut t, v);
    }
    let got: Vec<u16> = (64..=68).map(|c| lookup(&t, c)).collect();
    assert_eq!(got, [0, 6, 0, 7, 0]);
    // Cut off in the glyph array.
    t.pop();
    assert_eq!((lookup(&t, 65), lookup(&t, 67)), (6, 0));

    let mut t = Vec::new();
    for v in [6, 14, 0, 65, 2, 8, 9] {
        be16(&mut t, v);
    }
    let got: Vec<u16> = (64..=67).map(|c| lookup(&t, c)).collect();
    assert_eq!(got, [0, 8, 9, 0]);

    let t = format0(&[(255, 3)]);
    assert_eq!((lookup(&t, 255), lookup(&t, 256)), (3, 0));
    assert_eq!(lookup(&[0, 12, 0, 0], 65), 0);
}

#[test]
fn outlines_and_glyphs_match_the_strict_parser() {
    let data = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/data/sfnt/Go-Regular.ttf"
    ));
    let data = data.unwrap();
    let lim = Limits::default();
    let strict = Font::parse(&data, &lim).unwrap();
    let font = TrueType::parse(data).unwrap();
    assert_eq!(font.units_per_em(), strict.units_per_em());
    let (mut a, mut b) = (Buffer::new(&lim), Buffer::new(&lim));
    for id in 0..strict.num_glyphs() as u16 {
        let (work, _) = font.measure(id).unwrap();
        truetype::load_glyf(&strict, &mut a, GlyphIndex(id), 0, 0).unwrap();
        assert_eq!(font.outline(&mut b, id).unwrap(), a.segments(), "{id}");
        assert!(a.segments().len() as i64 <= work, "{id}: {work}");
        a.segs.v.clear();
    }
    for code in 0x20..0x250u16 {
        let want = strict.glyph_index(i32::from(code)).unwrap();
        assert_eq!(GlyphIndex(font.lookup(&font.unicode, code)), want);
    }
}

#[test]
fn a_glyph_is_measured_before_it_is_loaded() {
    let mut b = Buffer::new(&Limits::default());
    let mut hmtx = words(&[600, 0, 600, -5]);
    hmtx.extend(words(&[30, 7]));
    let mut hhea = vec![0; 36];
    hhea[35] = 2;
    let glyphs = [
        rect(500),
        compound(40, &[(0, 1), (0, 1)]),
        // USE_MY_METRICS.
        compound(40, &[(0x200, 1)]),
        compound(0, &[(0, 4)]),
        compound(0, &[(0x0808, 1)]),
        compound(0, &[(0, 99)]),
    ];
    let font = parse(&glyphs, &[(b"hmtx", hmtx), (b"hhea", hhea)]);
    assert_eq!(font.measure(0), Some((1, 0)));
    assert_eq!(font.measure(1), Some((5, 5)));
    assert_eq!(font.measure(2), Some((22, 10)));
    assert_eq!(font.measure(3), Some((11, 5)));
    // Itself, an offset in scaled units, and no glyph.
    for id in [4, 5, 6, 7, 0xffff] {
        assert_eq!(font.measure(id), None, "{id}");
    }
    let segments = font.outline(&mut b, 2).unwrap();
    let starts = segments.iter().filter(|s| s.op == SegmentOp::MoveTo);
    let starts: Vec<_> = starts.map(|s| (s.args[0].x.0, s.args[0].y.0)).collect();
    assert_eq!(starts, [(10, 20), (10, 20)]);

    // Each level is sixteen of the one below.
    let mut glyphs = vec![rect(500)];
    for id in 1..8 {
        glyphs.push(compound(0, &[(0, id); 16]));
    }
    let font = parse(&glyphs, &[]);
    assert!(font.measure(3).is_some());
    assert_eq!(font.measure(6), None);
}

#[test]
fn damaged_programs_are_refused_or_lose_glyphs() {
    assert!(TrueType::parse(Vec::new()).is_none());
    assert!(TrueType::parse(b"OTTO\0\0\0\0\0\0\0\0".to_vec()).is_none());
    let tables = [
        (b"cmap", cmap(&[(3, 1, format4(&[(65, 1)]))])),
        (b"post", post(&["A"])),
    ];
    let whole = truetype(&[rect(500)], &tables);
    let names: [&[u8]; 256] = [b"A"; 256];
    let mut b = Buffer::new(&Limits::default());
    for len in 0..whole.len() {
        // Whatever is left, nothing panics.
        if let Some(font) = TrueType::parse(whole[..len].to_vec()) {
            font.glyph_ids(&names, true);
            if font.measure(1).is_some() {
                let _ = font.outline(&mut b, 1);
            }
        }
    }
    // A location outside of glyf.
    let mut font = truetype(&[rect(500)], &[]);
    let loca = 12 + 16 * 4 + 1 + 6;
    font[loca + 4..loca + 6].copy_from_slice(&[0xff, 0xff]);
    assert_eq!(TrueType::parse(font).unwrap().measure(1), None);
}

/// An OpenType program of the tables `tables`, as they are.
pub(crate) fn opentype(tables: &[(&[u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut out = b"OTTO".to_vec();
    be16(&mut out, tables.len());
    out.resize(12, 0);
    let mut start = 12 + 16 * tables.len();
    for (tag, data) in tables {
        out.extend_from_slice(*tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(start as u32).to_be_bytes());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        start += data.len();
    }
    for (_, data) in tables {
        out.extend_from_slice(data);
    }
    out
}

#[test]
fn the_cff_table_of_an_opentype_program() {
    let mut head = vec![0; 54];
    head[18..20].copy_from_slice(&2048u16.to_be_bytes());
    let cff = (b"CFF ", vec![1, 2, 3]);
    let whole = opentype(&[(b"head", head), cff.clone()]);
    assert_eq!(cff_table(&whole), Some((&[1, 2, 3][..], Some(2048))));
    assert_eq!(cff_table(&opentype(&[cff])), Some((&[1, 2, 3][..], None)));
    assert_eq!(cff_table(&opentype(&[])), None);
    assert_eq!(cff_table(&truetype(&[], &[(b"CFF ", vec![1])])), None);
    for len in 0..whole.len() {
        let _ = cff_table(&whole[..len]);
    }
}
